//! Own mode's recovery after a restart against upstream's: a scratch upstream runs Replay turns
//! and is killed while they are under way, then upstream starts again on its database and own
//! mode recovers a copy of it, and the two are compared table by table.
//!
//! When it is killed, one thread waits on an approval, one on a question, one streams a long
//! turn with a message queued behind it, and one finished its turn and keeps its session.
//! It runs twice: with continuing a cut turn (`continueThreadsAfterServerUpdate`) off, and on,
//! when both continue the cut turns through the Replay agent (own mode with its provider
//! bridge) and are compared once those turns settle.
//!
//! ```sh
//! TERN_UPSTREAM_DIR=<installed checkout> TERN_NODE=<node 26.13.1> \
//! TERN_HARNESS_DIR=<scratch dir> T3CODE_PROVIDER_COMMIT_BATCHING=false \
//!   cargo test -p tern-server --test own_recovery -- --ignored differential --nocapture
//! ```

mod harness;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rusqlite::Connection;
use serde_json::{Value, json};
use tern_server::bridge;
use tern_server::own::turns::continuation;
use tern_server::own::{self, Own};

use harness::replay::*;
use harness::*;

const DISPATCH: &str = "orchestration.dispatchCommand";

/// Values that differ between two runs of one turn: how long a plan step took.
static DURATION: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| regex::Regex::new(r#"(\\?"durationMs\\?":)\d+"#).unwrap());

/// The continuation notice's summary as upstream words it, which names its product.
const UPSTREAM_SUMMARY: &str = "T3 Code restarted and resumed this turn";

/// The time in a reconcile's command id, which an event id carries percent-encoded.
static ENCODED_TIME: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
    regex::Regex::new(r"\d{4}-\d{2}-\d{2}T\d{2}%3A\d{2}%3A\d{2}\.\d+Z").unwrap()
});

fn query(db: &Path, sql: &str, thread: &str) -> i64 {
    Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        .and_then(|connection| connection.query_row(sql, [thread], |row| row.get(0)))
        .unwrap_or(0)
}

/// Waits until `sql` counts something for the thread.
async fn until(db: &Path, thread: &str, what: &str, sql: &str) {
    let started = Instant::now();
    while query(db, sql, thread) == 0 {
        assert!(
            started.elapsed() < Duration::from_secs(120),
            "{thread} never had {what}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// A pending request whose card waits, which lands after the request.
const PENDING_REQUEST: &str = "SELECT COUNT(*) FROM orchestration_v2_projection_runtime_requests r \
     WHERE thread_id = ?1 AND status = 'pending' \
     AND EXISTS (SELECT 1 FROM orchestration_v2_projection_turn_items i \
       WHERE i.thread_id = r.thread_id AND i.status = 'waiting' \
       AND json_extract(i.payload_json, '$.requestId') = r.runtime_request_id)";
const STREAMING: &str = "SELECT COUNT(*) FROM orchestration_v2_projection_messages \
     WHERE thread_id = ?1 AND streaming = 1";
const RUNNING: &str = "SELECT COUNT(*) FROM orchestration_v2_projection_provider_turns \
     WHERE thread_id = ?1 AND status = 'running'";

/// The threads under way when upstream is killed.
async fn script(address: &str, db: &Path, streaming: bool) {
    let mut socket = open(address).await;
    let mut id = 0;
    let mut dispatch = async |socket: &mut Socket, command: Value| {
        id += 1;
        let exit = call(socket, id, DISPATCH, &command).await;
        assert_eq!(exit["_tag"], "Success", "{command}: {exit}");
    };
    for (thread, scenario) in [
        ("t-idle", "todo-list"),
        ("t-approval", "approval"),
        ("t-question", "question"),
        // A continued turn plays the scenario again: a short one when it is continued.
        (
            "t-stream",
            if streaming {
                "bench-stream"
            } else {
                "showcase"
            },
        ),
    ] {
        dispatch(&mut socket, create_thread(thread, scenario)).await;
    }
    dispatch(&mut socket, message("t-idle", 0)).await;
    settle(db, "t-idle", 1).await;
    dispatch(&mut socket, message("t-approval", 0)).await;
    dispatch(&mut socket, message("t-question", 0)).await;
    until(db, "t-approval", "a pending approval", PENDING_REQUEST).await;
    until(db, "t-question", "a pending question", PENDING_REQUEST).await;
    dispatch(&mut socket, message("t-stream", 0)).await;
    until(db, "t-stream", "a running turn", RUNNING).await;
    let mut queued = message("t-stream", 1);
    queued["dispatchMode"] = json!({ "type": "queue_after_active" });
    dispatch(&mut socket, queued).await;
    if streaming {
        until(db, "t-stream", "a streaming message", STREAMING).await;
    }
}

/// Waits until no run is under way but those waiting on the user, and no effect is left.
async fn quiet(db: &Path) {
    let started = Instant::now();
    let mut calm = 0;
    while calm < 5 {
        let busy = query(
            db,
            "SELECT (SELECT COUNT(*) FROM orchestration_v2_projection_runs AS run \
               WHERE run.status IN ('preparing', 'starting', 'running') AND ?1 = ?1 \
                 AND NOT EXISTS (SELECT 1 FROM orchestration_v2_projection_runtime_requests AS request \
                   WHERE request.thread_id = run.thread_id AND request.status = 'pending')) \
             + (SELECT COUNT(*) FROM orchestration_v2_effect_outbox WHERE status IN ('pending', 'running'))",
            "",
        );
        calm = if busy == 0 { calm + 1 } else { 0 };
        assert!(
            started.elapsed() < Duration::from_secs(300),
            "the threads did not settle"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// Waits until upstream finished the recovery it runs before it takes commands.
async fn recovered(scratch: &Path) {
    let started = Instant::now();
    loop {
        let log = std::fs::read_to_string(scratch.join("upstream.log")).unwrap_or_default();
        if log.contains("V2 orchestration recovery completed") {
            return;
        }
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "upstream did not finish its recovery"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Kills a scratch upstream in `scratch` mid-turn, restarts it and recovers a copy in own mode,
/// with turns a restart cut short continued or not, and returns how the two differ.
async fn compare(checkout: &Path, node: &Path, scratch: &Path, continues: bool) -> Vec<String> {
    let root = scratch.join("workspace");
    std::fs::create_dir_all(root.join("main")).unwrap();
    let userdata = scratch.join("upstream/userdata");
    std::fs::create_dir_all(&userdata).unwrap();
    let mut settings = settings(node, checkout);
    settings["continueThreadsAfterServerUpdate"] = json!(continues);
    if continues {
        // The continued turns store what they stream once they end, whatever the timing.
        settings["responseStreamingMode"] = json!("turn");
    }
    std::fs::write(userdata.join("settings.json"), settings.to_string()).unwrap();
    let upstream = start_upstream(checkout, node, scratch);
    let upstream_db = upstream.base_dir.join("userdata/statev2.sqlite");
    let address = format!(
        "ws://127.0.0.1:{}/ws?orchestrationProtocol=2#{}",
        upstream.port, upstream.token
    );
    let mut socket = open(&address).await;
    let project = json!({ "type": "project.create", "commandId": "s-p-main", "projectId": "p-main", "title": "Main", "workspaceRoot": root.join("main") });
    let exit = call(&mut socket, 1, "projects.mutate", &project).await;
    assert_eq!(exit["_tag"], "Success", "{exit}");
    drop(socket);
    script(&address, &upstream_db, !continues).await;
    // Killed as a crash would end it: nothing reconciles before it ends.
    drop(upstream);

    let own_base = scratch.join("own");
    harness::copy_database(&upstream_db, &own_base.join("userdata"));
    std::fs::write(
        own_base.join("userdata/settings.json"),
        settings_text(&scratch.join("upstream")).unwrap(),
    )
    .unwrap();

    let upstream = start_upstream(checkout, node, scratch);
    recovered(scratch).await;
    if continues {
        quiet(&upstream_db).await;
    }
    let started = Instant::now();
    let (own, _): (std::sync::Arc<Own>, String) = start_own(&own_base).await;
    if continues {
        own.attach_bridge(bridge_command(node, scratch));
    }
    own.recover(own::turns::recovery::Trigger::Startup).await;
    if continues {
        quiet(own.db.path()).await;
    }
    eprintln!(
        "own mode recovered in {:.1} s",
        started.elapsed().as_secs_f64()
    );

    let comparable_dump = |db: &Path| -> BTreeMap<String, Vec<String>> {
        dump(db, &root, None)
            .into_iter()
            .map(|(table, rows)| {
                // Upstream's event log maintenance marks where its next prune starts, on a timer
                // of its own; own mode has no maintenance yet.
                let rows = rows
                    .into_iter()
                    .filter(|row| !row.contains(r#""projection_name":"event-log-prune-mark""#))
                    .map(|row| {
                        let row = ENCODED_TIME.replace_all(&row, "<time>");
                        DURATION
                            .replace_all(&row, "${1}<ms>")
                            .replace(UPSTREAM_SUMMARY, continuation::SUMMARY)
                    })
                    .collect::<Vec<_>>();
                (table, rows)
            })
            .collect()
    };
    let differences = table_differences(
        &comparable_dump(&upstream_db),
        &comparable_dump(own.db.path()),
    );
    drop(upstream);
    differences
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
    let mut differences = Vec::new();
    for (name, continues) in [("off", false), ("on", true)] {
        let found = compare(&checkout, &node, &scratch.join(name), continues).await;
        eprintln!("continuation {name}: {} differences", found.len());
        differences.extend(found.into_iter().map(|line| format!("{name}: {line}")));
    }
    for difference in &differences {
        eprintln!("  {difference}");
    }
    assert!(differences.is_empty(), "{} differences", differences.len());
}
