//! Own mode's forks against upstream's, with the Replay agent: `thread.fork` at a run and at the
//! latest stable run, the commands it refuses, and the forks' reads (bounded and whole
//! `orchestration.subscribeThread` snapshots and the history pages of a fork whose source has
//! older pages), compared table by table and read by read.
//!
//! The source threads are seeded on upstream and copied for own mode, then both get the same
//! fork commands.
//!
//! ```sh
//! TERN_UPSTREAM_DIR=<installed checkout> TERN_NODE=<node 26.13.1> \
//! TERN_HARNESS_DIR=<scratch dir> T3CODE_PROVIDER_COMMIT_BATCHING=false \
//!   cargo test -p tern-server --test own_forks -- --ignored differential --nocapture
//! ```

mod harness;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};

use harness::replay::*;
use harness::*;

const DISPATCH: &str = "orchestration.dispatchCommand";

/// Values that differ between two runs of one turn: how long a plan step took.
static DURATION: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| regex::Regex::new(r#"(\\?"durationMs\\?":)\d+"#).unwrap());
const SUBSCRIBE: &str = "orchestration.subscribeThread";
const PROTOCOL: (&str, &str) = ("x-t3-orchestration-protocol", "2");

/// The seeded threads: the Replay scenario each runs and how many messages it gets.
const THREADS: &[(&str, &str, usize)] = &[("t-src", "multi-turn", 12), ("t-short", "showcase", 2)];

/// The forks the script makes, which the reads read.
const FORKS: &[&str] = &["t-fork-run", "t-fork-latest", "t-fork-short", "t-fork-live"];

fn fork(command: &str, source: &str, target: &str, point: Value, title: Option<&str>) -> Value {
    let mut fork = json!({
        "type": "thread.fork",
        "commandId": command,
        "createdBy": "user",
        "creationSource": "web",
        "sourceThreadId": source,
        "targetThreadId": target,
        "sourcePoint": point,
    });
    if let Some(title) = title {
        fork["title"] = json!(title);
    }
    fork
}

fn run(thread: &str, ordinal: usize) -> Value {
    json!({ "type": "run", "runId": format!("run:thread:{thread}:ordinal:{ordinal}") })
}

/// The same fork commands to either server, then messages to two forks and a source.
async fn script(address: &str, db: &Path) -> Vec<Value> {
    let mut socket = open(address).await;
    let mut replies = Vec::new();
    let steps = [
        (
            "fork at a run",
            fork(
                "s-fork-run",
                "t-src",
                "t-fork-run",
                run("t-src", 3),
                Some("Thread t-src fork"),
            ),
        ),
        (
            "fork at the latest stable run",
            fork(
                "s-fork-latest",
                "t-src",
                "t-fork-latest",
                json!({ "type": "latest_stable" }),
                None,
            ),
        ),
        (
            "fork of a showcase turn",
            fork(
                "s-fork-short",
                "t-short",
                "t-fork-short",
                run("t-short", 2),
                None,
            ),
        ),
        (
            "fork to a thread that exists",
            fork("s-fork-exists", "t-short", "t-src", run("t-short", 1), None),
        ),
        (
            "fork of a missing thread",
            fork(
                "s-fork-missing",
                "t-missing",
                "t-fork-missing",
                run("t-missing", 1),
                None,
            ),
        ),
        (
            "fork at a run that is not there",
            fork(
                "s-fork-no-run",
                "t-src",
                "t-fork-no-run",
                run("t-src", 40),
                None,
            ),
        ),
        (
            "fork of a fork with no run",
            fork(
                "s-fork-of-fork",
                "t-fork-run",
                "t-fork-of-fork",
                json!({ "type": "latest_stable" }),
                None,
            ),
        ),
        (
            "a repeated fork",
            fork(
                "s-fork-run",
                "t-src",
                "t-fork-run",
                run("t-src", 3),
                Some("Thread t-src fork"),
            ),
        ),
    ];
    let mut id = 0;
    for (step, command) in steps {
        id += 1;
        let exit = call(&mut socket, id, DISPATCH, &command).await;
        replies.push(json!({ "step": step, "exit": exit }));
    }
    // A fork's first message carries its source's history; its second does not.
    for (step, thread, index, runs) in [
        ("first message to a fork", "t-fork-run", 0, 1),
        ("first message to the latest fork", "t-fork-latest", 0, 1),
        ("second message to a fork", "t-fork-run", 1, 2),
    ] {
        id += 1;
        let exit = call(&mut socket, id, DISPATCH, &message(thread, index)).await;
        replies.push(json!({ "step": step, "exit": exit }));
        settle(db, thread, runs).await;
        effects_done(db).await;
    }
    // A source made here, so both servers hold its session, takes messages after it was forked.
    id += 1;
    let exit = call(
        &mut socket,
        id,
        DISPATCH,
        &create_thread("t-live", "showcase"),
    )
    .await;
    replies.push(json!({ "step": "create a source", "exit": exit }));
    for index in 0..2 {
        id += 1;
        let exit = call(&mut socket, id, DISPATCH, &message("t-live", index)).await;
        replies.push(json!({ "step": format!("message {index} to a source"), "exit": exit }));
        settle(db, "t-live", index + 1).await;
        effects_done(db).await;
        if index == 0 {
            id += 1;
            let command = fork(
                "s-fork-live",
                "t-live",
                "t-fork-live",
                run("t-live", 1),
                None,
            );
            let exit = call(&mut socket, id, DISPATCH, &command).await;
            replies.push(json!({ "step": "fork a live thread", "exit": exit }));
        }
    }
    replies
}

/// Waits until no effect waits, such as a turn's checkpoint, so the next command comes after it.
async fn effects_done(db: &Path) {
    let started = std::time::Instant::now();
    loop {
        let waiting: i64 =
            rusqlite::Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
                .and_then(|connection| {
                    connection.query_row(
                        "SELECT COUNT(*) FROM orchestration_v2_effect_outbox \
                 WHERE status IN ('pending', 'running')",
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
            "{waiting} effects still waiting"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

fn synchronized(items: &[Value]) -> bool {
    items.iter().any(|item| item["kind"] == "synchronized")
}

async fn opening(address: &str, thread: &str, bounded: bool) -> Value {
    let mut socket = open(address).await;
    let mut streamed = Streamed::default();
    let payload = json!({
        "threadId": thread,
        "requestCompletionMarker": true,
        "acceptBoundedSnapshot": bounded,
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
    json!({ "items": streamed.items, "exit": streamed.exit })
}

fn history_path(thread: &str, cursor: &str) -> String {
    let cursor: String = url::form_urlencoded::byte_serialize(cursor.as_bytes()).collect();
    format!("/api/orchestration/threads/{thread}/history?cursor={cursor}")
}

/// Each fork's snapshots, and its older pages from the cursor its bounded snapshot gave.
async fn reads(address: &str, port: u16, token: &str) -> Vec<(String, Value)> {
    let bearer = format!("Bearer {token}");
    let auth = ("authorization", bearer.as_str());
    let mut observations = Vec::new();
    for thread in FORKS {
        let bounded = opening(address, thread, true).await;
        let whole = opening(address, thread, false).await;
        let mut cursor = bounded["items"].as_array().and_then(|items| {
            items
                .iter()
                .find_map(|item| item["historyCursor"].as_str().map(ToOwned::to_owned))
        });
        observations.push((format!("{thread} bounded"), bounded));
        observations.push((format!("{thread} whole"), whole));
        let mut page = 0;
        while let Some(at) = cursor.take()
            && page < 8
        {
            let (status, body) =
                http_get(port, &history_path(thread, &at), &[auth, PROTOCOL]).await;
            let body: Value = serde_json::from_str(&body).unwrap_or(Value::String(body));
            cursor = body["nextCursor"].as_str().map(ToOwned::to_owned);
            observations.push((
                format!("{thread} history {page}"),
                json!({ "status": status, "body": body }),
            ));
            page += 1;
        }
    }
    observations
}

/// The bridge own mode runs: from source, with the scratch home and only Node and the system
/// tools on its path, as the scratch upstream runs its providers.
fn bridge_command(node: &Path, scratch: &Path) -> tern_server::bridge::Command {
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
    let mut settings = settings(&node, &checkout);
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
    let mut id = 1;
    for (thread, scenario, messages) in THREADS {
        id += 1;
        let exit = call(&mut socket, id, DISPATCH, &create_thread(thread, scenario)).await;
        assert_eq!(exit["_tag"], "Success", "{exit}");
        for index in 0..*messages {
            id += 1;
            let exit = call(&mut socket, id, DISPATCH, &message(thread, index)).await;
            assert_eq!(exit["_tag"], "Success", "{exit}");
            settle(&upstream_db, thread, index + 1).await;
        }
    }
    drop(socket);
    tokio::time::sleep(Duration::from_secs(2)).await;

    let own_base = scratch.join("own");
    harness::copy_database(&upstream_db, &own_base.join("userdata"));
    std::fs::write(
        own_base.join("userdata/settings.json"),
        settings_text(&upstream.base_dir).unwrap(),
    )
    .unwrap();
    let (own, own_address) = start_own(&own_base).await;
    own.attach_bridge(bridge_command(&node, &scratch));

    let upstream_replies = script(&upstream_address, &upstream_db).await;
    let own_replies = script(&own_address, own.db.path()).await;
    let own_port = own_address
        .strip_prefix("ws://127.0.0.1:")
        .and_then(|rest| rest.split('/').next())
        .and_then(|port| port.parse().ok())
        .unwrap();
    let own_token = own_address.split_once('#').unwrap().1;
    let upstream_reads = reads(&upstream_address, upstream.port, &upstream.token).await;
    let own_reads = reads(&own_address, own_port, own_token).await;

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
    // The latest stable fork inherits more turns than a snapshot holds, so it pages.
    assert!(
        upstream_reads
            .iter()
            .any(|(name, _)| name == "t-fork-latest history 0"),
        "no fork had older pages"
    );
    if upstream_reads.len() != own_reads.len() {
        differences.push(format!(
            "upstream answered {} reads, own mode {}",
            upstream_reads.len(),
            own_reads.len()
        ));
    }
    differences.extend(reply_differences(
        &observed(&upstream_reads),
        &observed(&own_reads),
    ));
    eprintln!("{} differences", differences.len());
    for difference in &differences {
        eprintln!("  {difference}");
    }
    drop(upstream);
    assert!(differences.is_empty(), "{} differences", differences.len());
}
