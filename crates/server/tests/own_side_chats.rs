//! Own mode's side chats against upstream's, with the Replay agent: `thread.fork` with
//! `sideChat` at the latest stable run, at a run and before the parent's first turn, the side
//! chats it refuses, closing an unused one (`thread.delete` with `onlyIfUnused`), messages to
//! them, which carry what the parent did since (also a parent made here, which moves on after
//! its side chat opens), a fork of a side chat, and archiving,
//! unarchiving and deleting parents, which take their side chats with them. Tables, answers and
//! each side chat's `orchestration.subscribeThread` snapshots are compared, and both servers
//! advertise `capabilities.sideChats`.
//!
//! The parents are seeded on upstream and copied for own mode, then both get the same script.
//!
//! ```sh
//! TERN_UPSTREAM_DIR=<installed checkout> TERN_NODE=<node 26.13.1> \
//! TERN_HARNESS_DIR=<scratch dir> T3CODE_PROVIDER_COMMIT_BATCHING=false \
//!   cargo test -p tern-server --test own_side_chats -- --ignored differential --nocapture
//! ```

mod harness;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};

use harness::replay::*;
use harness::*;

const DISPATCH: &str = "orchestration.dispatchCommand";
const SUBSCRIBE: &str = "orchestration.subscribeThread";

/// Values that differ between two runs of one turn: how long a plan step took.
static DURATION: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| regex::Regex::new(r#"(\\?"durationMs\\?":)\d+"#).unwrap());

/// The seeded parents: the Replay scenario each runs and how many messages it gets.
const THREADS: &[(&str, &str, usize)] = &[("t-src", "multi-turn", 3), ("t-empty", "showcase", 0)];

/// The threads the script makes that take messages, which the reads read.
const SIDE_CHATS: &[&str] = &[
    "t-side",
    "t-side-run",
    "t-side-empty",
    "t-side-live",
    "t-fork-side",
];

fn fork(command: &str, source: &str, target: &str, point: Value, side_chat: bool) -> Value {
    let mut fork = json!({
        "type": "thread.fork",
        "commandId": command,
        "createdBy": "user",
        "creationSource": "web",
        "sourceThreadId": source,
        "targetThreadId": target,
        "sourcePoint": point,
    });
    if side_chat {
        // As tern's `/side` sends it.
        fork["title"] = json!("Side chat");
        fork["sideChat"] = json!(true);
    }
    fork
}

fn run(thread: &str, ordinal: usize) -> Value {
    json!({ "type": "run", "runId": format!("run:thread:{thread}:ordinal:{ordinal}") })
}

fn latest() -> Value {
    json!({ "type": "latest_stable" })
}

fn thread_command(command: &str, kind: &str, thread: &str) -> Value {
    json!({ "type": kind, "commandId": command, "threadId": thread })
}

fn close_unused(command: &str, thread: &str) -> Value {
    let mut close = thread_command(command, "thread.delete", thread);
    close["onlyIfUnused"] = json!(true);
    close
}

/// The same commands to either server.
async fn script(address: &str, db: &Path) -> Vec<Value> {
    let mut socket = open(address).await;
    let mut script = Script {
        socket: &mut socket,
        id: 0,
        replies: Vec::new(),
    };
    for (step, command) in [
        (
            "side chat at the latest stable run",
            fork("s-side", "t-src", "t-side", latest(), true),
        ),
        (
            "side chat at a run",
            fork("s-side-run", "t-src", "t-side-run", run("t-src", 1), true),
        ),
        (
            "side chat before the first turn",
            fork("s-side-empty", "t-empty", "t-side-empty", latest(), true),
        ),
        (
            "side chat at a run of a thread without runs",
            fork(
                "s-side-no-run",
                "t-empty",
                "t-side-no-run",
                run("t-empty", 1),
                true,
            ),
        ),
        (
            "side chat of a side chat",
            fork("s-side-side", "t-side", "t-side-side", latest(), true),
        ),
        (
            "an unused side chat",
            fork("s-side-unused", "t-src", "t-side-unused", latest(), true),
        ),
        (
            "close an unused side chat",
            close_unused("s-close-unused", "t-side-unused"),
        ),
    ] {
        script.send(step, command).await;
    }
    // The first message carries what the parent did since the fork point; the second does not.
    for (step, command, thread, runs) in [
        (
            "first message to a side chat",
            message("t-side", 0),
            "t-side",
            1,
        ),
        (
            "first message to a side chat at a run",
            message("t-side-run", 0),
            "t-side-run",
            1,
        ),
        (
            "first message to a side chat before the first turn",
            message("t-side-empty", 0),
            "t-side-empty",
            1,
        ),
        (
            "second message to a side chat",
            message("t-side", 1),
            "t-side",
            2,
        ),
    ] {
        script.send(step, command).await;
        settle(db, thread, runs).await;
        effects_done(db).await;
    }
    // A parent made here, so both servers hold its session, moves on after its side chat opens;
    // the side chat's first message carries that run.
    script
        .send("create a parent", create_thread("t-live", "multi-turn"))
        .await;
    for (step, command, thread, runs) in [
        (
            "first message to the parent",
            message("t-live", 0),
            "t-live",
            1,
        ),
        (
            "side chat of the parent",
            fork("s-side-live", "t-live", "t-side-live", latest(), true),
            "t-live",
            1,
        ),
        (
            "second message to the parent",
            message("t-live", 1),
            "t-live",
            2,
        ),
        (
            "first message to a side chat after its parent moved on",
            message("t-side-live", 0),
            "t-side-live",
            1,
        ),
    ] {
        script.send(step, command).await;
        settle(db, thread, runs).await;
        effects_done(db).await;
    }
    script
        .send(
            "close a used side chat",
            close_unused("s-close-used", "t-side"),
        )
        .await;
    script
        .send(
            "fork of a side chat",
            fork(
                "s-fork-side",
                "t-side",
                "t-fork-side",
                run("t-side", 1),
                false,
            ),
        )
        .await;
    script
        .send(
            "first message to a fork of a side chat",
            message("t-fork-side", 0),
        )
        .await;
    settle(db, "t-fork-side", 1).await;
    effects_done(db).await;
    // Unarchive restores only the side chats the parent's archive took.
    for (step, command) in [
        (
            "archive a side chat",
            thread_command("s-archive-side", "thread.archive", "t-side-run"),
        ),
        (
            "archive the parent",
            thread_command("s-archive-src", "thread.archive", "t-src"),
        ),
        (
            "unarchive the parent",
            thread_command("s-unarchive-src", "thread.unarchive", "t-src"),
        ),
        (
            "delete the parent",
            thread_command("s-delete-src", "thread.delete", "t-src"),
        ),
        (
            "delete a parent before its first turn",
            thread_command("s-delete-empty", "thread.delete", "t-empty"),
        ),
    ] {
        script.send(step, command).await;
        effects_done(db).await;
    }
    script.replies
}

/// The script's socket and the answers it got.
struct Script<'a> {
    socket: &'a mut Socket,
    id: u64,
    replies: Vec<Value>,
}

impl Script<'_> {
    async fn send(&mut self, step: &str, command: Value) {
        self.id += 1;
        let exit = call(self.socket, self.id, DISPATCH, &command).await;
        self.replies.push(json!({ "step": step, "exit": exit }));
    }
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

/// Each side chat's whole snapshot: its own rows only, the parent's left to the handoff.
async fn reads(address: &str) -> Vec<(String, Value)> {
    let mut observations = Vec::new();
    for thread in SIDE_CHATS {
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

/// `capabilities.sideChats` from the environment descriptor clients read before they connect.
async fn side_chats_advertised(port: u16) -> Value {
    let (status, body) = http_get(port, "/.well-known/t3/environment", &[]).await;
    assert_eq!(status, 200, "{body}");
    let descriptor: Value = serde_json::from_str(&body).unwrap();
    descriptor["capabilities"]["sideChats"].clone()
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
    // A repository, so a parent's turns snapshot the worktree its side chats share and theirs
    // record missing checkpoints instead.
    let main = root.join("main");
    repository(&main);
    std::fs::write(main.join("README.md"), "# Main\n").unwrap();
    git(&main, &["add", "-A"]);
    git(&main, &["commit", "-q", "-m", "first"]);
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
    let own_port: u16 = own_address
        .strip_prefix("ws://127.0.0.1:")
        .and_then(|rest| rest.split('/').next())
        .and_then(|port| port.parse().ok())
        .unwrap();

    let mut differences = Vec::new();
    let advertised = (
        side_chats_advertised(upstream.port).await,
        side_chats_advertised(own_port).await,
    );
    if advertised != (json!(true), json!(true)) {
        differences.push(format!(
            "capabilities.sideChats: upstream {}, own mode {}",
            advertised.0, advertised.1
        ));
    }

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
                    .map(|row| DURATION.replace_all(&row, "${1}<ms>").into_owned())
                    .collect();
                (table, rows)
            })
            .collect()
    };
    differences.extend(table_differences(
        &comparable_dump(&upstream_db),
        &comparable_dump(own.db.path()),
    ));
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
    eprintln!("{} differences", differences.len());
    for difference in &differences {
        eprintln!("  {difference}");
    }
    drop(upstream);
    assert!(differences.is_empty(), "{} differences", differences.len());
}
