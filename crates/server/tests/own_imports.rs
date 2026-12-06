//! Own mode's turns on threads imported from V1 transcripts against upstream's, with the Replay
//! agent: the first message, which carries the transcript as a handoff, the turns after it, a
//! message queued behind the first turn, and a fork of an imported thread with a fresh message
//! it refuses and its first message, compared table by table and read by read.
//!
//! V1 threads are written into a stopped scratch upstream's database, their shells imported
//! (`fixtures/reconcile-legacy-shells.ts`), and upstream imports their transcripts when it starts;
//! own mode starts on a copy taken once that is done, and both get the same commands.
//!
//! ```sh
//! TERN_UPSTREAM_DIR=<installed checkout> TERN_NODE=<node 26.13.1> \
//! TERN_HARNESS_DIR=<scratch dir> T3CODE_PROVIDER_COMMIT_BATCHING=false \
//!   cargo test -p tern-server --test own_imports -- --ignored differential --nocapture
//! ```

mod harness;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rusqlite::Connection;
use serde_json::{Value, json};
use tern_server::own;

use harness::replay::*;
use harness::*;

const DISPATCH: &str = "orchestration.dispatchCommand";
const SUBSCRIBE: &str = "orchestration.subscribeThread";

/// Values that differ between two runs of one turn: how long a plan step took.
static DURATION: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| regex::Regex::new(r#"(\\?"durationMs\\?":)\d+"#).unwrap());

/// The threads the reads read.
const READ: &[&str] = &["v-a", "v-b", "v-c", "t-fork-a"];

/// A time `seconds` after an hour ago, as V1 wrote times.
fn at(seconds: i64) -> String {
    let base = jiff::Timestamp::now().as_second() / 60 * 60 - 3_600;
    jiff::Timestamp::from_second(base + seconds)
        .unwrap()
        .strftime("%Y-%m-%dT%H:%M:%S%.3fZ")
        .to_string()
}

/// A V1 thread on the Replay agent with `turns` questions and answers, and a last question
/// without an answer when `dangling`.
fn v1_thread(connection: &Connection, id: &str, turns: usize, dangling: bool) {
    connection
        .execute(
            "INSERT INTO projection_threads (thread_id, project_id, title, model_selection_json, \
             runtime_mode, interaction_mode, created_at, updated_at) \
             VALUES (?1, 'p-main', ?2, '{\"instanceId\":\"devReplay\",\"model\":\"multi-turn\"}', \
             'full-access', 'default', ?3, ?4)",
            rusqlite::params![id, format!("Legacy {id}"), at(0), at(30)],
        )
        .unwrap();
    let mut messages: Vec<(String, &str, String)> = (0..turns)
        .flat_map(|turn| {
            [
                (
                    format!("{id}-{turn}-u"),
                    "user",
                    format!("Question {turn} in {id}"),
                ),
                (
                    format!("{id}-{turn}-a"),
                    "assistant",
                    format!("Answer {turn} in {id}"),
                ),
            ]
        })
        .collect();
    if dangling {
        messages.push((format!("{id}-last"), "user", format!("Unanswered in {id}")));
    }
    for (index, (message, role, text)) in messages.iter().enumerate() {
        let time = at(60 + index as i64);
        connection
            .execute(
                "INSERT INTO projection_thread_messages (message_id, thread_id, role, text, \
                 is_streaming, created_at, updated_at, attachments_json) \
                 VALUES (?1, ?2, ?3, ?4, 0, ?5, ?5, NULL)",
                rusqlite::params![message, id, role, text, time],
            )
            .unwrap();
    }
}

/// Waits until no V1 transcript is pending and no effect waits, such as a turn's checkpoint.
async fn imported(db: &Path) {
    let started = Instant::now();
    loop {
        let waiting: i64 =
            Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
                .and_then(|connection| {
                    connection.query_row(
                        "SELECT (SELECT COUNT(*) FROM orchestration_v2_legacy_imports \
                         WHERE transcript_imported_at IS NULL) + \
                         (SELECT COUNT(*) FROM orchestration_v2_effect_outbox \
                         WHERE status IN ('pending', 'running'))",
                        [],
                        |row| row.get(0),
                    )
                })
                .unwrap_or(1);
        if waiting == 0 {
            return;
        }
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "{waiting} still waiting"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

fn fork(command: &str, source: &str, target: &str) -> Value {
    json!({
        "type": "thread.fork",
        "commandId": command,
        "createdBy": "user",
        "creationSource": "web",
        "sourceThreadId": source,
        "targetThreadId": target,
        "sourcePoint": { "type": "latest_stable" },
    })
}

/// The same commands to either server.
async fn script(address: &str, db: &Path) -> Vec<Value> {
    let mut socket = open(address).await;
    let mut replies = Vec::new();
    let mut id = 0;
    let mut send = async |socket: &mut Socket, step: &str, command: Value| {
        id += 1;
        let exit = call(socket, id, DISPATCH, &command).await;
        json!({ "step": step, "exit": exit })
    };
    // The first message carries the transcript; the second does not.
    replies.push(send(&mut socket, "first message to v-a", message("v-a", 0)).await);
    settle(db, "v-a", 1).await;
    imported(db).await;
    replies.push(send(&mut socket, "second message to v-a", message("v-a", 1)).await);
    settle(db, "v-a", 2).await;
    imported(db).await;
    // A transcript that ends with a question.
    replies.push(send(&mut socket, "first message to v-b", message("v-b", 0)).await);
    settle(db, "v-b", 1).await;
    imported(db).await;
    // A message queued behind the first turn starts on the conversation it left.
    replies.push(send(&mut socket, "first message to v-c", message("v-c", 0)).await);
    let mut queued = message("v-c", 1);
    queued["dispatchMode"] = json!({ "type": "queue_after_active" });
    queued.as_object_mut().unwrap().remove("deliveryIntent");
    replies.push(send(&mut socket, "queued message to v-c", queued).await);
    settle(db, "v-c", 2).await;
    imported(db).await;
    // An imported thread without runs has nothing to fork; one with runs does.
    replies.push(
        send(
            &mut socket,
            "fork of v-d",
            fork("s-fork-d", "v-d", "t-fork-d"),
        )
        .await,
    );
    replies.push(
        send(
            &mut socket,
            "fork of v-a",
            fork("s-fork-a", "v-a", "t-fork-a"),
        )
        .await,
    );
    // A fresh session cannot start before the fork's context is applied.
    let mut fresh = message("t-fork-a", 9);
    fresh["freshContext"] = json!(true);
    replies.push(send(&mut socket, "fresh message to the fork", fresh).await);
    replies.push(
        send(
            &mut socket,
            "first message to the fork",
            message("t-fork-a", 0),
        )
        .await,
    );
    settle(db, "t-fork-a", 1).await;
    imported(db).await;
    replies
}

fn synchronized(items: &[Value]) -> bool {
    items.iter().any(|item| item["kind"] == "synchronized")
}

async fn reads(address: &str) -> Vec<(String, Value)> {
    let mut observations = Vec::new();
    for thread in READ {
        let mut socket = open(address).await;
        let mut streamed = Streamed::default();
        let payload = json!({
            "threadId": thread,
            "requestCompletionMarker": true,
            "acceptBoundedSnapshot": false,
        });
        start_stream(&mut socket, 1, SUBSCRIBE, &payload).await;
        collect(
            &mut socket,
            1,
            &mut streamed,
            synchronized,
            Duration::from_secs(20),
        )
        .await;
        observations.push((
            (*thread).to_owned(),
            json!({ "items": streamed.items, "exit": streamed.exit }),
        ));
    }
    observations
}

/// The bridge own mode runs: from source, with the scratch home and only Node and the system
/// tools on its path, as the scratch upstream runs its providers.
fn bridge_command(node: &Path, checkout: &Path, scratch: &Path) -> tern_server::bridge::Command {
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
    let mut settings = settings(&node, &checkout);
    settings["responseStreamingMode"] = json!("turn");
    std::fs::write(userdata.join("settings.json"), settings.to_string()).unwrap();

    // A database upstream made, with a project.
    let upstream = start_upstream(&checkout, &node, &scratch);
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
    drop(upstream);

    // V1 threads, their shells imported and their transcripts pending.
    {
        let connection = Connection::open(&upstream_db).unwrap();
        v1_thread(&connection, "v-a", 3, false);
        v1_thread(&connection, "v-b", 1, true);
        v1_thread(&connection, "v-c", 2, false);
        v1_thread(&connection, "v-d", 1, false);
    }
    let output = std::process::Command::new(&node)
        .current_dir(&checkout)
        .env("HOME", scratch.join("upstream-home"))
        .arg(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/reconcile-legacy-shells.ts"),
        )
        .arg(&checkout)
        .arg(&upstream_db)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    // Upstream imports the transcripts as it starts; own mode starts on what it made.
    let upstream = start_upstream(&checkout, &node, &scratch);
    let upstream_address = format!(
        "ws://127.0.0.1:{}/ws?orchestrationProtocol=2#{}",
        upstream.port, upstream.token
    );
    imported(&upstream_db).await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    let own_base = scratch.join("own");
    harness::copy_database(&upstream_db, &own_base.join("userdata"));
    std::fs::write(
        own_base.join("userdata/settings.json"),
        settings_text(&upstream.base_dir).unwrap(),
    )
    .unwrap();
    let (own, own_address) = start_own(&own_base).await;
    own.attach_bridge(bridge_command(&node, &checkout, &scratch));

    let upstream_replies = script(&upstream_address, &upstream_db).await;
    let own_replies = script(&own_address, own.db.path()).await;
    let upstream_reads = reads(&upstream_address).await;
    let own_reads = reads(&own_address).await;

    let comparable_dump = |db: &Path| -> BTreeMap<String, Vec<String>> {
        dump(db, &root, None)
            .into_iter()
            .map(|(table, rows)| {
                let rows = rows
                    .into_iter()
                    .filter(|row| !row.contains(r#""projection_name":"event-log-prune-mark""#))
                    .map(|row| {
                        // Upstream's legacy import summary names its product; tern's names none.
                        let row = row.replace(
                            "from the previous T3 Code orchestrator.",
                            "from the previous orchestrator.",
                        );
                        DURATION.replace_all(&row, "${1}<ms>").into_owned()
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
    let observed = |reads: &[(String, Value)]| -> Vec<Value> {
        reads
            .iter()
            .map(|(name, value)| {
                let text = DURATION
                    .replace_all(&value.to_string(), "${1}<ms>")
                    .into_owned();
                let value: Value = serde_json::from_str(&text).unwrap();
                json!({ "step": name, "exit": normalize_value(&value, &root) })
            })
            .collect()
    };
    differences.extend(reply_differences(
        &observed(&upstream_reads),
        &observed(&own_reads),
    ));
    // The first turn carried the transcript.
    let handoffs: i64 = Connection::open(own.db.path())
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM orchestration_v2_projection_context_handoffs \
             WHERE json_extract(payload_json, '$.strategy') = 'manual_context'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(handoffs >= 3, "{handoffs} transcripts handed over");
    eprintln!("{} differences", differences.len());
    for difference in &differences {
        eprintln!("  {difference}");
    }
    drop(upstream);
    assert!(differences.is_empty(), "{} differences", differences.len());
}
