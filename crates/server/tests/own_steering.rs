//! Own mode's steering against upstream's: a message sent with `deliveryIntent: "steer"` to a
//! running Replay turn, which the Replay agent takes by interrupting its turn and starting it
//! again (`supportsSteeringByInterruptRestart`), compared table by table once the run settled.
//!
//! Each steered turn holds at its plan until the steer interrupts it, and the turn the first of
//! two steers restarts holds before its first frame until the second one interrupts it
//! (`fixtures/hold-replay-agent.mjs`), so what an interrupted turn stored does not depend on
//! timing.
//!
//! ```sh
//! TERN_UPSTREAM_DIR=<installed checkout> TERN_NODE=<node 26.13.1> \
//! TERN_HARNESS_DIR=<scratch dir> T3CODE_PROVIDER_COMMIT_BATCHING=false \
//!   cargo test -p tern-server --test own_steering -- --ignored differential --nocapture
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

/// The second steer into `t-parked` lands while the interrupted turn settles, so where its
/// events and receipt sit in the log depends on timing; what they hold does not.
static POSITION: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
    regex::Regex::new(r#"("(?:sequence|stream_version|result_sequence)":)\d+"#).unwrap()
});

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

/// A turn, a steer into it, and the turn the steer restarts; then a turn with a message queued
/// behind it that is promoted to steer it; then two steers in a row, the second parked until the
/// first one's restart runs; then a steer after a model change.
async fn script(address: &str, db: &Path) -> Vec<Value> {
    let mut socket = open(address).await;
    let mut replies = Vec::new();
    let mut id = 0;
    let mut send = async |socket: &mut Socket, step: &str, command: Value| {
        id += 1;
        let exit = call(socket, id, DISPATCH, &command).await;
        json!({ "step": step, "exit": exit })
    };
    let plan = |thread: &str| {
        format!(
            "SELECT COUNT(*) FROM orchestration_v2_projection_turn_items \
             WHERE thread_id = '{thread}' AND type = 'todo_list'"
        )
    };
    replies.push(
        send(
            &mut socket,
            "create t-steer",
            create_thread("t-steer", "showcase"),
        )
        .await,
    );
    replies.push(
        send(
            &mut socket,
            "message t-steer",
            held(message("t-steer", 0), HOLD_AFTER_PLAN),
        )
        .await,
    );
    until(db, "the turn's plan", &plan("t-steer")).await;
    let mut steer = message("t-steer", 1);
    steer["deliveryIntent"] = json!("steer");
    replies.push(send(&mut socket, "steer", steer).await);
    quiet(db).await;

    replies.push(
        send(
            &mut socket,
            "create t-promote",
            create_thread("t-promote", "showcase"),
        )
        .await,
    );
    replies.push(
        send(
            &mut socket,
            "message t-promote",
            held(message("t-promote", 0), HOLD_AFTER_PLAN),
        )
        .await,
    );
    let mut queued = message("t-promote", 1);
    queued["dispatchMode"] = json!({ "type": "queue_after_active" });
    replies.push(send(&mut socket, "queue", queued).await);
    until(db, "the turn's plan", &plan("t-promote")).await;
    let promote = json!({
        "type": "queued-message.promote-to-steer",
        "commandId": "s-t-promote-promote",
        "threadId": "t-promote",
        "queuedRunId": "run:thread:t-promote:ordinal:2",
        "targetRunId": "run:thread:t-promote:ordinal:1",
    });
    replies.push(send(&mut socket, "promote", promote).await);
    quiet(db).await;

    // A second steer while the first one's restart has not started the turn again waits for it.
    replies.push(
        send(
            &mut socket,
            "create t-parked",
            create_thread("t-parked", "showcase"),
        )
        .await,
    );
    replies.push(
        send(
            &mut socket,
            "message t-parked",
            held(message("t-parked", 0), HOLD_AFTER_PLAN),
        )
        .await,
    );
    until(db, "the turn's plan", &plan("t-parked")).await;
    for index in [1, 2] {
        let mut steer = message("t-parked", index);
        if index == 1 {
            steer = held(steer, HOLD_FROM_START);
        }
        steer["deliveryIntent"] = json!("steer");
        let mut reply = send(&mut socket, &format!("steer {index}"), steer).await;
        if index == 2 {
            reply["exit"]["value"]["sequence"] = json!("<sequence>");
        }
        replies.push(reply);
    }
    quiet(db).await;

    // A steer after the thread's model changed restarts the turn on the new model.
    replies.push(
        send(
            &mut socket,
            "create t-model",
            create_thread("t-model", "showcase"),
        )
        .await,
    );
    replies.push(
        send(
            &mut socket,
            "message t-model",
            held(message("t-model", 0), HOLD_AFTER_PLAN),
        )
        .await,
    );
    until(db, "the turn's plan", &plan("t-model")).await;
    let model = json!({
        "type": "thread.model-selection.set",
        "commandId": "s-t-model-model",
        "threadId": "t-model",
        "modelSelection": { "instanceId": "devReplay", "model": "multi-turn" },
    });
    replies.push(send(&mut socket, "model", model).await);
    let mut steer = message("t-model", 1);
    steer["deliveryIntent"] = json!("steer");
    replies.push(send(&mut socket, "steer t-model", steer).await);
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
                    .map(|row| {
                        if row.contains(r#""t-parked""#) {
                            POSITION.replace_all(&row, "${1}<n>").into_owned()
                        } else {
                            row
                        }
                    })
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
