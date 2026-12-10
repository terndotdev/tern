//! Own mode's handling of an agent's background work against upstream's: a turn that starts a
//! background command which finishes after the turn ended, the turn the provider then starts on
//! its own to report it (the wake run), a tool call the agent makes in that turn, a settle of the
//! thread afterwards, a settle while a background command still runs, and one while a timer
//! the agent waits on still runs, compared table by
//! table, answer by answer and item by item of `orchestration.subscribeThread`.
//!
//! The agent is `fixtures/fake-claude.mjs`, a stand-in for the Claude Code CLI that upstream's
//! Claude adapter drives through the Agent SDK as it drives the real one. No model runs.
//! `differential` starts a scratch upstream server with a Claude instance on it, copies the
//! database once the projects exist, runs the same script through both, own mode with its
//! provider bridge, and compares, with the tool answers the fake agent got:
//!
//! ```sh
//! TERN_UPSTREAM_DIR=<installed checkout> TERN_NODE=<node 26.13.1> \
//! TERN_HARNESS_DIR=<scratch dir> T3CODE_PROVIDER_COMMIT_BATCHING=false \
//!   cargo test -p tern-server --test own_background_work -- --ignored differential --nocapture
//! ```
//!
//! `TERN_UPSTREAM_ONLY=1` runs the script through upstream alone and writes its tables, answers
//! and streams to the scratch folder, for porting.

mod harness;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rusqlite::{Connection, OptionalExtension};
use serde_json::{Value, json};
use tern_server::bridge;
use tern_server::own::{self, Own};

use harness::*;

const DISPATCH: &str = "orchestration.dispatchCommand";
const INSTANCE: &str = "claudeFake";
const AGENT: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/fake-claude.mjs"
);

/// The threads, each in a project of its own.
const THREADS: &[&str] = &["wake", "hold", "timer"];

fn read_only(db: &Path) -> Connection {
    Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap()
}

/// The fake CLI's command for one side, which records into `log`.
fn agent_command(scratch: &Path, node: &Path, side: &str, log: &Path) -> PathBuf {
    let bin = scratch.join(format!("agent-bin-{side}"));
    std::fs::create_dir_all(&bin).unwrap();
    let command = bin.join("claude");
    std::fs::write(
        &command,
        format!(
            "#!/bin/sh\nFAKE_CLAUDE_LOG='{log}' FAKE_CLAUDE_BACKGROUND_GATE='{log}' exec '{}' '{}' \"$@\"\n",
            node.display(),
            Path::new(AGENT).display(),
            log = log.display(),
        ),
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&command, std::fs::Permissions::from_mode(0o755)).unwrap();
    command
}

fn settings(command: &Path, claude_home: &Path) -> Value {
    json!({
        "responseStreamingMode": "turn",
        "providerInstances": {
            INSTANCE: {
                "displayName": "Claude (fake)",
                "driver": "claudeAgent",
                "config": {
                    "binaryPath": command,
                    "homePath": claude_home,
                },
            },
        },
    })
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

fn create_thread(thread: &str) -> Value {
    json!({
        "type": "thread.create",
        "commandId": format!("s-{thread}"),
        "threadId": format!("t-{thread}"),
        "projectId": format!("p-{thread}"),
        "title": format!("Thread {thread}"),
        "createdBy": "user",
        "creationSource": "web",
        "modelSelection": { "instanceId": INSTANCE, "model": "claude-sonnet-4-6" },
        "runtimeMode": "full-access",
        "interactionMode": "default",
        "branch": null,
        "worktreePath": null,
    })
}

fn message(thread: &str, index: usize, text: &str) -> Value {
    json!({
        "type": "message.dispatch",
        "commandId": format!("s-{thread}-m{index}"),
        "threadId": thread,
        "messageId": format!("m-{thread}-{index}"),
        "text": text,
        "attachments": [],
        "createdBy": "user",
        "creationSource": "web",
        "dispatchMode": { "type": "start_immediately" },
        "deliveryIntent": "auto",
    })
}

fn settle(thread: &str, index: usize) -> Value {
    json!({
        "type": "thread.settle",
        "commandId": format!("s-{thread}-settle{index}"),
        "threadId": thread,
    })
}

/// Waits until `query` on the database holds, or fails after a while.
async fn until(db: &Path, what: &str, query: &str, thread: &str) {
    let started = Instant::now();
    loop {
        let holds: bool = read_only(db)
            .query_row(query, [thread], |row| row.get(0))
            .optional()
            .ok()
            .flatten()
            .unwrap_or(false);
        if holds {
            return;
        }
        assert!(
            started.elapsed() < Duration::from_secs(120),
            "{thread}: {what}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Wait for the initialized thread before the fake CLI sends its first background tool call.
async fn release_background(db: &Path, log: &Path, name: &str) {
    until(
        db,
        "did not store the initialized Claude thread",
        "SELECT EXISTS (SELECT 1 FROM orchestration_v2_projection_provider_threads
          WHERE thread_id = ?1 AND json_extract(payload_json, '$.status') = 'active'
          AND json_extract(payload_json, '$.nativeThreadRef.nativeId') NOT LIKE 'pending:%'
          AND json_type(payload_json, '$.nativeMetadata.claudeAttachmentBudget') = 'object')",
        &format!("t-{name}"),
    )
    .await;
    std::fs::write(log.with_extension(format!("jsonl.{name}.ready")), "").unwrap();
}

/// Waits until the thread has `runs` runs, none under way, and its effects ran.
async fn quiet(db: &Path, thread: &str, runs: usize) {
    until(
        db,
        "did not settle",
        &format!(
            "SELECT (SELECT COUNT(*) FROM orchestration_v2_projection_runs WHERE thread_id = ?1) >= {runs} \
             AND NOT EXISTS (SELECT 1 FROM orchestration_v2_projection_runs WHERE thread_id = ?1 \
               AND status IN ('preparing', 'queued', 'starting', 'running', 'waiting')) \
             AND NOT EXISTS (SELECT 1 FROM orchestration_v2_effect_outbox WHERE thread_id = ?1 \
               AND status IN ('pending', 'running'))"
        ),
        thread,
    )
    .await;
    // Let the last snapshots and the session's status land.
    tokio::time::sleep(Duration::from_millis(500)).await;
}

/// The background task list of the thread's provider threads, as one JSON array.
const ROSTER: &str = "SELECT COALESCE((SELECT json_group_array(value) FROM \
     orchestration_v2_projection_provider_threads, \
     json_each(payload_json, '$.pendingBackgroundTasks') WHERE thread_id = ?1), '[]')";

/// The fake agent's records of one side.
fn records(log: &Path) -> Vec<Value> {
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect()
}

/// Runs the script and returns the answers and each thread's stream.
async fn script(
    address: &str,
    db: &Path,
    log: &Path,
) -> (Vec<Value>, BTreeMap<String, Vec<Value>>) {
    let mut socket = open(address).await;
    let mut replies = Vec::new();
    let mut streams = BTreeMap::new();
    let mut id = 100;
    let mut send = async |socket: &mut Socket, step: &str, payload: Value| {
        id += 1;
        let exit = call(socket, id, DISPATCH, &payload).await;
        replies.push(json!({ "step": step, "exit": exit }));
    };
    for thread in THREADS {
        send(
            &mut socket,
            &format!("create {thread}"),
            create_thread(thread),
        )
        .await;
    }
    let watchers = [
        watch_thread(address, "t-wake").await,
        watch_thread(address, "t-hold").await,
        watch_thread(address, "t-timer").await,
    ];

    // A background command that finishes after the turn: the provider's own turn reports it
    // as the wake run, in which the agent calls a tool of the thread's.
    send(
        &mut socket,
        "message to t-wake",
        message("t-wake", 0, "Run it in the background. BG-WAKE"),
    )
    .await;
    release_background(db, log, "wake").await;
    quiet(db, "t-wake", 2).await;
    let started = Instant::now();
    while !records(log).iter().any(|record| record["event"] == "tool") {
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "the wake turn called no tool"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    quiet(db, "t-wake", 2).await;
    until(
        db,
        "kept its finished background work",
        &format!("SELECT ({ROSTER}) = '[]'"),
        "t-wake",
    )
    .await;
    send(&mut socket, "settle t-wake", settle("t-wake", 0)).await;
    quiet(db, "t-wake", 2).await;

    // A background command that is still running when the thread is settled: the agent does not
    // wait on it, so the settle goes ahead and ends it with the session.
    send(
        &mut socket,
        "message to t-hold",
        message("t-hold", 0, "Build in the background. BG-HOLD"),
    )
    .await;
    release_background(db, log, "hold").await;
    quiet(db, "t-hold", 1).await;
    until(
        db,
        "listed no background work",
        &format!("SELECT ({ROSTER}) != '[]'"),
        "t-hold",
    )
    .await;
    send(&mut socket, "settle t-hold", settle("t-hold", 0)).await;
    until(
        db,
        "kept the background work its settle ended",
        &format!("SELECT ({ROSTER}) = '[]'"),
        "t-hold",
    )
    .await;
    quiet(db, "t-hold", 1).await;

    // A timer the agent waits on, still running: the settle is refused, and the timer stays.
    send(
        &mut socket,
        "message to t-timer",
        message("t-timer", 0, "Wait an hour, then check. BG-TIMER"),
    )
    .await;
    release_background(db, log, "timer").await;
    quiet(db, "t-timer", 1).await;
    until(
        db,
        "listed no background work",
        &format!("SELECT ({ROSTER}) != '[]'"),
        "t-timer",
    )
    .await;
    send(&mut socket, "settle t-timer", settle("t-timer", 0)).await;
    quiet(db, "t-timer", 1).await;

    for (thread, watcher) in ["t-wake", "t-hold", "t-timer"].into_iter().zip(watchers) {
        streams.insert(thread.to_owned(), watcher.finish(db).await.items);
    }
    (replies, streams)
}

fn stream_lines(items: &[Value], root: &Path) -> Vec<String> {
    items
        .iter()
        .map(|item| normalize(&item.to_string(), root))
        .collect()
}

const SESSION_STATUS: &str = "provider-session.updated";

/// Each event's sequence and stream version counted without the sessions' status events, which
/// get none.
#[derive(Default)]
struct Apart {
    sequences: BTreeMap<i64, Option<i64>>,
    versions: BTreeMap<i64, Option<i64>>,
}

fn apart(db: &Path) -> Apart {
    let rows: Vec<(i64, String, String)> = read_only(db)
        .prepare(
            "SELECT sequence, event_type, stream_id FROM orchestration_events ORDER BY sequence",
        )
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    let mut apart = Apart::default();
    let mut next = 1;
    let mut versions: BTreeMap<String, i64> = BTreeMap::new();
    for (sequence, kind, stream) in rows {
        if kind == SESSION_STATUS {
            apart.sequences.insert(sequence, None);
            apart.versions.insert(sequence, None);
            continue;
        }
        apart.sequences.insert(sequence, Some(next));
        next += 1;
        let version = versions.entry(stream).or_insert(0);
        apart.versions.insert(sequence, Some(*version));
        *version += 1;
    }
    apart
}

/// The event log's rows renumbered by [`apart`].
fn events_apart(rows: Vec<String>, apart: &Apart) -> Vec<String> {
    rows.into_iter()
        .map(|row| {
            let mut row: Value = serde_json::from_str(&row).unwrap();
            let sequence = row["sequence"].as_i64().unwrap();
            row["sequence"] = json!(apart.sequences[&sequence]);
            row["stream_version"] = json!(apart.versions[&sequence]);
            row.to_string()
        })
        .collect()
}

/// A stream's items as comparable text, renumbered by [`apart`]: the status events by
/// themselves, sorted, after the rest in order.
fn stream_apart(items: &[Value], apart: &Apart, root: &Path) -> Vec<String> {
    let (status, rest): (Vec<Value>, Vec<Value>) = items
        .iter()
        .cloned()
        .map(|mut item| {
            if let Some(sequence) = item["sequence"].as_i64() {
                item["sequence"] = json!(apart.sequences.get(&sequence).copied().flatten());
            }
            item
        })
        .partition(|item| item["event"]["type"] == SESSION_STATUS);
    let mut status = stream_lines(&status, root);
    status.sort();
    let mut lines = stream_lines(&rest, root);
    lines.extend(status);
    lines
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs an installed upstream checkout and Node; see the file's comment"]
async fn differential() {
    let checkout = PathBuf::from(std::env::var("TERN_UPSTREAM_DIR").expect("TERN_UPSTREAM_DIR"));
    let node = PathBuf::from(std::env::var("TERN_NODE").expect("TERN_NODE"));
    let scratch = scratch_dir();
    let root = scratch.join("workspace");
    for thread in THREADS {
        std::fs::create_dir_all(root.join(thread)).unwrap();
    }
    let upstream_log = scratch.join("agent-upstream.jsonl");
    let own_log = scratch.join("agent-own.jsonl");
    let upstream_command = agent_command(&scratch, &node, "upstream", &upstream_log);
    let own_command = agent_command(&scratch, &node, "own", &own_log);
    let claude_home = scratch.join("claude-home");
    std::fs::create_dir_all(&claude_home).unwrap();
    let userdata = scratch.join("upstream/userdata");
    std::fs::create_dir_all(&userdata).unwrap();
    std::fs::write(
        userdata.join("settings.json"),
        settings(&upstream_command, &claude_home).to_string(),
    )
    .unwrap();
    // Upstream runs its providers with only Node and the system tools on its path, as own mode's
    // bridge does.
    let path = format!("{}:/usr/bin:/bin", node.parent().unwrap().display());
    let upstream = start_upstream_with(&checkout, &node, &scratch, &[("PATH", path)]);
    let upstream_db = upstream.base_dir.join("userdata/statev2.sqlite");
    let upstream_address = format!(
        "ws://127.0.0.1:{}/ws?orchestrationProtocol=2#{}",
        upstream.port, upstream.token
    );
    let mut socket = open(&upstream_address).await;
    for (index, thread) in THREADS.iter().enumerate() {
        let project = json!({ "type": "project.create", "commandId": format!("s-p-{thread}"), "projectId": format!("p-{thread}"), "title": thread, "workspaceRoot": root.join(thread) });
        let exit = call(&mut socket, index as u64 + 1, "projects.mutate", &project).await;
        assert_eq!(exit["_tag"], "Success", "{exit}");
    }
    drop(socket);
    tokio::time::sleep(Duration::from_secs(1)).await;

    let own_base = scratch.join("own");
    harness::copy_database(&upstream_db, &own_base.join("userdata"));
    // Own mode's agent records apart from upstream's.
    let own_settings = settings_text(&upstream.base_dir).unwrap().replace(
        &*upstream_command.to_string_lossy(),
        &own_command.to_string_lossy(),
    );
    std::fs::write(own_base.join("userdata/settings.json"), own_settings).unwrap();

    let started = Instant::now();
    let (upstream_replies, upstream_streams) =
        script(&upstream_address, &upstream_db, &upstream_log).await;
    eprintln!(
        "upstream ran the script in {:.1} s",
        started.elapsed().as_secs_f64()
    );
    if std::env::var_os("TERN_UPSTREAM_ONLY").is_some() {
        std::fs::write(
            scratch.join("upstream-tables.json"),
            serde_json::to_string_pretty(&dump(&upstream_db, &root, None)).unwrap(),
        )
        .unwrap();
        std::fs::write(
            scratch.join("replies.json"),
            serde_json::to_string_pretty(&upstream_replies).unwrap(),
        )
        .unwrap();
        for (thread, items) in &upstream_streams {
            std::fs::write(
                scratch.join(format!("{thread}.upstream.jsonl")),
                stream_lines(items, &root).join("\n"),
            )
            .unwrap();
        }
        return;
    }
    let (own, own_address): (Arc<Own>, String) = start_own(&own_base).await;
    own.attach_bridge(bridge_command(&node, &checkout, &scratch));
    let started = Instant::now();
    let (own_replies, own_streams) = script(&own_address, own.db.path(), &own_log).await;
    eprintln!(
        "own mode ran the script in {:.1} s",
        started.elapsed().as_secs_f64()
    );

    let upstream_apart = apart(&upstream_db);
    let own_apart = apart(own.db.path());
    let comparable_dump = |db: &Path, apart: &Apart| -> BTreeMap<String, Vec<String>> {
        dump(db, &root, None)
            .into_iter()
            .map(|(table, rows)| {
                // Upstream's event log maintenance marks where its next prune starts, on a timer
                // of its own; own mode has no maintenance yet.
                let rows: Vec<String> = rows
                    .into_iter()
                    .filter(|row| !row.contains(r#""projection_name":"event-log-prune-mark""#))
                    .collect();
                let mut rows = if table == "orchestration_events" {
                    events_apart(rows, apart)
                } else {
                    rows
                };
                rows.sort();
                (table, rows)
            })
            .collect()
    };
    let upstream_tables = comparable_dump(&upstream_db, &upstream_apart);
    let own_tables = comparable_dump(own.db.path(), &own_apart);
    std::fs::write(
        scratch.join("upstream-tables.json"),
        serde_json::to_string_pretty(&upstream_tables).unwrap(),
    )
    .unwrap();
    std::fs::write(
        scratch.join("own-tables.json"),
        serde_json::to_string_pretty(&own_tables).unwrap(),
    )
    .unwrap();
    let mut differences = table_differences(&upstream_tables, &own_tables);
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
    // The agent's prompts and tool answers, which must not refuse the wake run's caller.
    let (upstream_records, own_records) = (records(&upstream_log), records(&own_log));
    for record in &own_records {
        assert!(
            !record.to_string().contains("no longer owns"),
            "the wake run's tool call was refused: {record}"
        );
    }
    if upstream_records
        .iter()
        .map(|record| normalize(&record.to_string(), &root))
        .ne(own_records
            .iter()
            .map(|record| normalize(&record.to_string(), &root)))
    {
        differences.push(format!(
            "the agent's records differ: upstream {upstream_records:?}, own mode {own_records:?}"
        ));
    }
    for (thread, items) in &upstream_streams {
        let upstream_lines = stream_apart(items, &upstream_apart, &root);
        let own_lines = stream_apart(&own_streams[thread], &own_apart, &root);
        std::fs::write(
            scratch.join(format!("{thread}.upstream.jsonl")),
            upstream_lines.join("\n"),
        )
        .unwrap();
        std::fs::write(
            scratch.join(format!("{thread}.own.jsonl")),
            own_lines.join("\n"),
        )
        .unwrap();
        if upstream_lines != own_lines {
            let at = upstream_lines
                .iter()
                .zip(&own_lines)
                .position(|(left, right)| left != right)
                .unwrap_or(upstream_lines.len().min(own_lines.len()));
            differences.push(format!(
                "{thread}'s stream differs at item {at} of {} and {}",
                upstream_lines.len(),
                own_lines.len()
            ));
        }
    }
    eprintln!("{} differences", differences.len());
    for difference in &differences {
        eprintln!("  {difference}");
    }
    drop(upstream);
    assert!(differences.is_empty(), "{} differences", differences.len());
}
