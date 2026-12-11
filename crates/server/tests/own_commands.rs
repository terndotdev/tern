//! Own mode's slash commands against upstream's, with the Replay agent: `/compact` on an empty
//! thread and after a turn, a message after it, `/logout`, which the Replay agent takes as text,
//! and a command sent as a steer to a running turn, which queues and is then promoted, compared
//! table by table once the threads settled.
//!
//! The running turn is the holding Replay agent's (`fixtures/hold-replay-agent.mjs`), held at its
//! plan until a Stop after the promote ends it, and the queue is then resumed: the Replay agent's
//! next frame comes 250 ms after the plan, and whether the steer landed before or after it
//! changed the order of the stored events.
//!
//! ```sh
//! TERN_UPSTREAM_DIR=<installed checkout> TERN_NODE=<node 26.13.1> \
//! TERN_HARNESS_DIR=<scratch dir> T3CODE_PROVIDER_COMMIT_BATCHING=false \
//!   cargo test -p tern-server --test own_commands -- --ignored differential --nocapture
//! ```

mod harness;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rusqlite::Connection;
use serde_json::{Value, json};
use tern_server::bridge;
use tern_server::own::Own;

use harness::replay::*;
use harness::*;

const DISPATCH: &str = "orchestration.dispatchCommand";

/// Values that differ between two runs of one turn: how long a plan step took.
static DURATION: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| regex::Regex::new(r#"(\\?"durationMs\\?":)\d+"#).unwrap());

fn query(db: &Path, sql: &str) -> i64 {
    Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        .and_then(|connection| connection.query_row(sql, [], |row| row.get(0)))
        .unwrap_or(0)
}

/// Waits until `sql` counts something.
async fn until(db: &Path, what: &str, sql: &str) {
    let started = Instant::now();
    while query(db, sql) == 0 {
        assert!(
            started.elapsed() < Duration::from_secs(120),
            "never had {what}"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// Waits until no run is under way and no effect is left.
async fn quiet(db: &Path) {
    let started = Instant::now();
    let mut calm = 0;
    while calm < 5 {
        let busy = query(
            db,
            "SELECT (SELECT COUNT(*) FROM orchestration_v2_projection_runs \
               WHERE status IN ('preparing', 'starting', 'running')) \
             + (SELECT COUNT(*) FROM orchestration_v2_effect_outbox WHERE status IN ('pending', 'running'))",
        );
        calm = if busy == 0 { calm + 1 } else { 0 };
        assert!(
            started.elapsed() < Duration::from_secs(300),
            "the threads did not settle"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// Each case on a thread of its own.
async fn script(address: &str, db: &Path) -> Vec<Value> {
    let mut socket = open(address).await;
    let mut replies = Vec::new();
    let mut id = 0;
    let mut send = async |socket: &mut Socket, step: &str, command: Value| {
        id += 1;
        let exit = call(socket, id, DISPATCH, &command).await;
        json!({ "step": step, "exit": exit })
    };
    let say = |thread: &str, index: usize, text: &str| {
        let mut message = message(thread, index);
        message["text"] = json!(text);
        message
    };
    let plan = |thread: &str| {
        format!(
            "SELECT COUNT(*) FROM orchestration_v2_projection_turn_items \
             WHERE thread_id = '{thread}' AND type = 'todo_list'"
        )
    };

    // `/compact` first, then a message, which names the thread.
    replies.push(
        send(
            &mut socket,
            "create t-empty",
            create_thread("t-empty", "multi-turn"),
        )
        .await,
    );
    replies.push(
        send(
            &mut socket,
            "compact t-empty",
            say("t-empty", 0, " /compact "),
        )
        .await,
    );
    quiet(db).await;
    replies.push(send(&mut socket, "message t-empty", message("t-empty", 1)).await);
    quiet(db).await;

    // `/compact` after a turn, then `/logout` and another command as text.
    replies.push(
        send(
            &mut socket,
            "create t-compact",
            create_thread("t-compact", "multi-turn"),
        )
        .await,
    );
    replies.push(send(&mut socket, "message t-compact", message("t-compact", 0)).await);
    quiet(db).await;
    replies.push(
        send(
            &mut socket,
            "compact t-compact",
            say("t-compact", 1, "/compact"),
        )
        .await,
    );
    quiet(db).await;
    replies.push(
        send(
            &mut socket,
            "logout t-compact",
            say("t-compact", 2, "/logout"),
        )
        .await,
    );
    quiet(db).await;
    replies.push(
        send(
            &mut socket,
            "review t-compact",
            say("t-compact", 3, "/review the diff"),
        )
        .await,
    );
    quiet(db).await;

    // A command sent as a steer waits, and promoting it moves it first.
    replies.push(
        send(
            &mut socket,
            "create t-queue",
            create_thread("t-queue", "showcase"),
        )
        .await,
    );
    replies.push(
        send(
            &mut socket,
            "message t-queue",
            held(message("t-queue", 0), HOLD_AFTER_PLAN),
        )
        .await,
    );
    let mut queued = message("t-queue", 1);
    queued["dispatchMode"] = json!({ "type": "queue_after_active" });
    queued.as_object_mut().unwrap().remove("deliveryIntent");
    replies.push(send(&mut socket, "queue t-queue", queued).await);
    until(db, "the turn's plan", &plan("t-queue")).await;
    let mut steer = say("t-queue", 2, "/review now");
    steer["deliveryIntent"] = json!("steer");
    replies.push(send(&mut socket, "steer t-queue", steer).await);
    let promote = json!({
        "type": "queued-message.promote-to-steer",
        "commandId": "s-t-queue-promote",
        "threadId": "t-queue",
        "queuedRunId": "run:thread:t-queue:ordinal:3",
        "targetRunId": "run:thread:t-queue:ordinal:1",
    });
    replies.push(send(&mut socket, "promote t-queue", promote).await);
    // A promoted command still only queues, so Stop ends the held turn and resuming the queue
    // runs the command first.
    let stop =
        json!({ "type": "thread.stop", "commandId": "s-t-queue-stop", "threadId": "t-queue" });
    replies.push(send(&mut socket, "stop t-queue", stop).await);
    quiet(db).await;
    let resume =
        json!({ "type": "queue.resume", "commandId": "s-t-queue-resume", "threadId": "t-queue" });
    replies.push(send(&mut socket, "resume t-queue", resume).await);
    quiet(db).await;
    replies
}

/// The bridge own mode runs: from source, with the scratch home and only Node and the system
/// tools on its path, as the scratch upstream runs its providers.
fn bridge_command(node: &Path, scratch: &Path) -> bridge::Command {
    let home = scratch.join("bridge-home");
    let tmp = scratch.join("bridge-tmp");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&tmp).unwrap();
    let path = format!("{}:/usr/bin:/bin", node.parent().unwrap().display());
    let mut command = source_bridge(node)
        .env("HOME", &home)
        .env("PATH", path)
        .env("TMPDIR", &tmp);
    command.clear_env = true;
    command
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs upstream's checkout and Node"]
async fn differential() {
    let checkout = PathBuf::from(std::env::var("TERN_UPSTREAM_DIR").expect("TERN_UPSTREAM_DIR"));
    let node = PathBuf::from(std::env::var("TERN_NODE").expect("TERN_NODE"));
    let scratch = scratch_dir();
    let root = scratch.join("workspace");
    std::fs::create_dir_all(root.join("main")).unwrap();
    let userdata = scratch.join("upstream/userdata");
    std::fs::create_dir_all(&userdata).unwrap();
    let mut settings = holding_settings(&node, &checkout);
    settings["responseStreamingMode"] = json!("turn");
    std::fs::write(userdata.join("settings.json"), settings.to_string()).unwrap();
    let upstream = start_upstream(&checkout, &node, &scratch);
    let upstream_db = upstream.base_dir.join("userdata/statev2.sqlite");
    let upstream_address = format!(
        "ws://127.0.0.1:{}/ws?orchestrationProtocol=2#{}",
        upstream.port, upstream.token
    );
    let mut socket = open(&upstream_address).await;
    let project = json!({ "type": "project.create", "commandId": "s-p-main", "projectId": "p-main", "title": "Main", "workspaceRoot": root.join("main") });
    let exit = call(&mut socket, 1, "projects.mutate", &project).await;
    assert_eq!(exit["_tag"], "Success", "{exit}");
    drop(socket);
    tokio::time::sleep(Duration::from_secs(1)).await;

    let own_base = scratch.join("own");
    harness::copy_database(&upstream_db, &own_base.join("userdata"));
    std::fs::write(
        own_base.join("userdata/settings.json"),
        settings_text(&upstream.base_dir).unwrap(),
    )
    .unwrap();
    let (own, own_address): (Arc<Own>, String) = start_own(&own_base).await;
    own.attach_bridge(bridge_command(&node, &scratch));

    let upstream_replies = script(&upstream_address, &upstream_db).await;
    let own_replies = script(&own_address, own.db.path()).await;

    let comparable_dump = |db: &Path| -> BTreeMap<String, Vec<String>> {
        dump(db, &root, None)
            .into_iter()
            .map(|(table, rows)| {
                let rows = rows
                    .into_iter()
                    .filter(|row| !row.contains(r#""projection_name":"event-log-prune-mark""#))
                    .map(|row| DURATION.replace_all(&row, "${1}<ms>").into_owned())
                    .collect();
                (table, rows)
            })
            .collect()
    };
    let mut differences = table_differences(
        &comparable_dump(&upstream_db),
        &comparable_dump(own.db.path()),
    );
    let normalized = |replies: &[Value]| -> Vec<Value> {
        replies
            .iter()
            .map(|reply| normalize_value(reply, &root))
            .collect()
    };
    differences.extend(reply_differences(
        &normalized(&upstream_replies),
        &normalized(&own_replies),
    ));
    eprintln!("{} differences", differences.len());
    for difference in &differences {
        eprintln!("  {difference}");
    }
    drop(upstream);
    assert!(differences.is_empty(), "{} differences", differences.len());
}
