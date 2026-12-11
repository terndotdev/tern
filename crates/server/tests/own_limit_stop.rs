//! Own mode's Stop and snooze of threads a usage limit holds against upstream's, compared table
//! by table and answer by answer.
//!
//! Replay threads get an armed limit recovery (`limitRecovery` with `autoResume`) whose reset is
//! past or still to come, written into the thread as upstream's usage limit worker would: one
//! idle, and one with a turn running and a message queued behind it. The usage limits come from
//! `fixtures/fake-claude.mjs`, a stand-in for the Claude Code CLI that upstream's Claude adapter
//! drives through the Agent SDK and own mode's Claude adapter through its Node pipe, which fails
//! a LIMIT prompt on Claude's usage limit; its reset time is written into the failure, as the
//! providers that report one do. A message queued behind that limit, a snooze and Stop follow:
//! the limited turn (HOLD-LIMIT) fails only once the message is queued, when the harness
//! releases it.
//!
//! ```sh
//! TERN_UPSTREAM_DIR=<installed checkout> TERN_NODE=<node 26.13.1> \
//! TERN_HARNESS_DIR=<scratch dir> T3CODE_PROVIDER_COMMIT_BATCHING=false \
//!   cargo test -p tern-server --test own_limit_stop -- --ignored differential --nocapture
//! ```

mod harness;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rusqlite::Connection;
use serde_json::{Map, Value, json};
use tern_server::bridge;
use tern_server::own::{self, Own};

use harness::replay::*;
use harness::*;

const DISPATCH: &str = "orchestration.dispatchCommand";
const CLAUDE: &str = "claudeFake";
const AGENT: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/fake-claude.mjs"
);
const PAST: &str = "2026-12-01T00:00:00.000Z";
const FUTURE: &str = "2099-01-01T00:00:00.000Z";

/// Values that differ between two runs of one turn: how long a plan step took.
static DURATION: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| regex::Regex::new(r#"(\\?"durationMs\\?":)\d+"#).unwrap());

fn query(db: &Path, sql: &str) -> i64 {
    Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        .and_then(|connection| connection.query_row(sql, [], |row| row.get(0)))
        .unwrap_or(0)
}

async fn until(db: &Path, what: &str, sql: &str) {
    let started = Instant::now();
    while query(db, sql) == 0 {
        assert!(
            started.elapsed() < Duration::from_secs(120),
            "never had {what}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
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

fn write(db: &Path) -> Connection {
    let connection = Connection::open(db).unwrap();
    connection.busy_timeout(Duration::from_secs(10)).unwrap();
    connection
}

/// Arms the thread's usage limit recovery, as the limit worker leaves it, in the place the
/// thread's schema keeps it.
fn arm(db: &Path, thread: &str, run_ordinal: u32, reset_at: &str) {
    let connection = write(db);
    let payload: String = connection
        .query_row(
            "SELECT payload_json FROM orchestration_v2_projection_threads WHERE thread_id = ?1",
            [thread],
            |row| row.get(0),
        )
        .unwrap();
    let stored: Map<String, Value> = serde_json::from_str(&payload).unwrap();
    let run_id = format!("run:thread:{thread}:ordinal:{run_ordinal}");
    let recovery = json!({
        "requestId": format!("limit-arm:{thread}:{run_id}"),
        "runId": run_id,
        "resetAt": reset_at,
        "autoResume": true,
        "snooze": false,
    });
    let after = [
        "lastSnoozeWakeAt",
        "snoozedAt",
        "snoozedUntil",
        "unsettledAt",
        "settledAt",
    ]
    .into_iter()
    .find(|key| stored.contains_key(*key))
    .unwrap();
    let mut armed = Map::new();
    for (key, value) in stored {
        if key == "limitRecovery" {
            continue;
        }
        let place = key == after;
        armed.insert(key, value);
        if place {
            armed.insert("limitRecovery".into(), recovery.clone());
        }
    }
    connection
        .execute(
            "UPDATE orchestration_v2_projection_threads SET payload_json = ?2 WHERE thread_id = ?1",
            rusqlite::params![thread, Value::Object(armed).to_string()],
        )
        .unwrap();
}

/// Gives the usage limit a thread's latest run failed on a reset time.
fn reset_at(db: &Path, thread: &str, reset_at: &str) {
    let changed = write(db)
        .execute(
            "UPDATE orchestration_v2_projection_turn_items \
             SET payload_json = json_set(payload_json, '$.failure.resetAt', ?2) \
             WHERE thread_id = ?1 AND type = 'error' \
               AND json_extract(payload_json, '$.failure.class') = 'usage_limit'",
            rusqlite::params![thread, reset_at],
        )
        .unwrap();
    assert!(changed > 0, "{thread} failed on a usage limit");
}

fn create_claude_thread(thread: &str) -> Value {
    let mut command = create_thread(thread, "default");
    command["modelSelection"] = json!({ "instanceId": CLAUDE, "model": "claude-sonnet-4-6" });
    command
}

/// A message whose turn fails on Claude's usage limit: at once with `LIMIT`, or once the harness
/// releases it with `HOLD-LIMIT`.
fn limited(thread: &str, index: usize, limit: &str) -> Value {
    let mut command = message(thread, index);
    command["text"] = json!(format!("Message {index} to {thread}. {limit}"));
    command
}

fn queued(thread: &str, index: usize) -> Value {
    let mut command = message(thread, index);
    command["dispatchMode"] = json!({ "type": "queue_after_active" });
    command
}

fn stop(thread: &str) -> Value {
    json!({ "type": "thread.stop", "commandId": format!("s-{thread}-stop"), "threadId": thread })
}

fn plan(thread: &str) -> String {
    format!(
        "SELECT COUNT(*) FROM orchestration_v2_projection_turn_items \
         WHERE thread_id = '{thread}' AND run_id = 'run:thread:{thread}:ordinal:2' \
           AND type = 'todo_list'"
    )
}

/// The same steps through one server; `db` is its database, and `release` the file whose
/// writing lets its fake Claude fail a held turn.
async fn script(address: &str, db: &Path, release: &Path) -> Vec<Value> {
    let mut socket = open(address).await;
    let mut replies = Vec::new();
    let mut id = 0;
    let mut send = async |socket: &mut Socket, step: &str, command: Value| {
        id += 1;
        let exit = call(socket, id, DISPATCH, &command).await;
        json!({ "step": step, "exit": exit })
    };

    // An idle thread with an armed recovery whose reset is past, as a copied running thread
    // keeps it, and one whose reset is still to come.
    for (thread, reset) in [("t-past", PAST), ("t-future", FUTURE)] {
        replies.push(send(&mut socket, "create", create_thread(thread, "todo-list")).await);
        replies.push(send(&mut socket, "message", message(thread, 0)).await);
        settle(db, thread, 1).await;
        quiet(db).await;
        arm(db, thread, 1, reset);
        replies.push(send(&mut socket, &format!("stop {thread}"), stop(thread)).await);
        quiet(db).await;
    }

    // A running turn with a message queued behind it.
    for (thread, reset) in [("t-run-past", PAST), ("t-run-future", FUTURE)] {
        replies.push(send(&mut socket, "create", create_thread(thread, "showcase")).await);
        replies.push(send(&mut socket, "message", message(thread, 0)).await);
        settle(db, thread, 1).await;
        quiet(db).await;
        // The turn holds at its plan until Stop ends it.
        let held_message = held(message(thread, 1), HOLD_AFTER_PLAN);
        replies.push(send(&mut socket, "message", held_message).await);
        until(db, "the turn's plan", &plan(thread)).await;
        replies.push(send(&mut socket, "queue", queued(thread, 2)).await);
        arm(db, thread, 1, reset);
        replies.push(send(&mut socket, &format!("stop {thread}"), stop(thread)).await);
        quiet(db).await;
    }

    // A usage limit with a reset to come and a message queued behind it, which snoozes; then
    // Stop. And one whose reset passed, with nothing queued.
    replies.push(send(&mut socket, "create", create_claude_thread("t-limited")).await);
    let held_message = limited("t-limited", 0, "HOLD-LIMIT");
    replies.push(send(&mut socket, "message", held_message).await);
    until(
        db,
        "the limited turn running",
        "SELECT COUNT(*) FROM orchestration_v2_projection_provider_turns \
         WHERE thread_id = 't-limited' AND status = 'running'",
    )
    .await;
    // Claude takes a message sent while its turn runs into that turn; one sent without a
    // delivery intent only queues.
    let mut queue = queued("t-limited", 1);
    queue.as_object_mut().unwrap().remove("deliveryIntent");
    replies.push(send(&mut socket, "queue", queue).await);
    until(
        db,
        "the message queued",
        "SELECT COUNT(*) FROM orchestration_v2_projection_runs \
         WHERE thread_id = 't-limited' AND status = 'queued'",
    )
    .await;
    std::fs::write(release, "").unwrap();
    quiet(db).await;
    reset_at(db, "t-limited", FUTURE);
    let snooze = json!({
        "type": "thread.snooze",
        "commandId": "s-t-limited-snooze",
        "threadId": "t-limited",
        "snoozedUntil": FUTURE,
    });
    replies.push(send(&mut socket, "snooze t-limited", snooze).await);
    replies.push(send(&mut socket, "stop t-limited", stop("t-limited")).await);
    quiet(db).await;

    replies.push(
        send(
            &mut socket,
            "create",
            create_claude_thread("t-limited-past"),
        )
        .await,
    );
    let limited_message = limited("t-limited-past", 0, "LIMIT");
    replies.push(send(&mut socket, "message", limited_message).await);
    settle(db, "t-limited-past", 1).await;
    quiet(db).await;
    reset_at(db, "t-limited-past", PAST);
    replies.push(send(&mut socket, "stop t-limited-past", stop("t-limited-past")).await);
    quiet(db).await;
    replies
}

/// The fake Claude Code for one side, as its Claude instance's binary, released by `release`.
fn agent_command(scratch: &Path, node: &Path, side: &str, release: &Path) -> PathBuf {
    let bin = scratch.join(format!("agent-bin-{side}"));
    std::fs::create_dir_all(&bin).unwrap();
    let command = bin.join("claude");
    std::fs::write(
        &command,
        format!(
            "#!/bin/sh\nFAKE_CLAUDE_RELEASE='{}' exec '{}' '{}' \"$@\"\n",
            release.display(),
            node.display(),
            Path::new(AGENT).display()
        ),
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&command, std::fs::Permissions::from_mode(0o755)).unwrap();
    command
}

/// The bridge own mode runs: from source, with the scratch home and only Node and the system
/// tools on its path, as the scratch upstream runs its providers.
fn bridge_command(node: &Path, checkout: &Path, scratch: &Path) -> bridge::Command {
    let home = scratch.join("bridge-home");
    let tmp = scratch.join("bridge-tmp");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&tmp).unwrap();
    let path = format!("{}:/usr/bin:/bin", node.parent().unwrap().display());
    let mut command = own::source_bridge(node, checkout)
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
    let upstream_release = scratch.join("release-upstream");
    let own_release = scratch.join("release-own");
    let upstream_command = agent_command(&scratch, &node, "upstream", &upstream_release);
    let own_command = agent_command(&scratch, &node, "own", &own_release);
    let claude_home = scratch.join("claude-home");
    std::fs::create_dir_all(&claude_home).unwrap();
    settings["providerInstances"][CLAUDE] = json!({
        "displayName": "Claude (fake)",
        "driver": "claudeAgent",
        "config": { "binaryPath": upstream_command, "homePath": claude_home },
    });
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
    // Own mode's fake Claude waits for its own release.
    let own_settings = settings_text(&upstream.base_dir).unwrap().replace(
        &*upstream_command.to_string_lossy(),
        &own_command.to_string_lossy(),
    );
    std::fs::write(own_base.join("userdata/settings.json"), own_settings).unwrap();
    let (own, own_address): (Arc<Own>, String) = start_own(&own_base).await;
    own.attach_bridge(bridge_command(&node, &checkout, &scratch));

    let upstream_replies = script(&upstream_address, &upstream_db, &upstream_release).await;
    let own_replies = script(&own_address, own.db.path(), &own_release).await;

    let comparable_dump = |db: &Path| -> BTreeMap<String, Vec<String>> {
        dump(db, &root, None)
            .into_iter()
            .map(|(table, rows)| {
                let rows = if table == "orchestration_events" {
                    session_status_apart(rows)
                } else {
                    rows
                };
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
