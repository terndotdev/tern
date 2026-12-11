//! Own mode's Resume of a run (`message.dispatch` with `manualContinuationOfRunId`, which tern's
//! client sends after it switches Claude accounts) against upstream's, compared table by table,
//! answer by answer and prompt by prompt.
//!
//! The Claude threads run on `fixtures/fake-claude.mjs`, a stand-in for the Claude Code CLI that
//! upstream's Claude adapter drives through the Agent SDK: a turn stopped by a usage limit and
//! resumed, then resumed again from the same run; a completed turn resumed; a long turn Stop
//! interrupted, then resumed; a Resume that asks to queue. A thread on `fixtures/fake-acp-agent.mjs`
//! (ACP v1, on the generic ACP path, which cannot resume natively) has a held turn Stop
//! interrupted and is resumed too. No model runs.
//!
//! No agent that tern keeps both fails on a usage limit and lacks a native resume, so the
//! provider without one is resumed from Stop; the Resume of a usage limit stays covered by the
//! Claude thread above.
//!
//! ```sh
//! TERN_UPSTREAM_DIR=<installed checkout> TERN_NODE=<node 26.13.1> \
//! TERN_HARNESS_DIR=<scratch dir> T3CODE_PROVIDER_COMMIT_BATCHING=false \
//!   cargo test -p tern-server --test own_manual_continuation -- --ignored differential --nocapture
//! ```

mod harness;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rusqlite::{Connection, OptionalExtension};
use serde_json::{Value, json};
use tern_server::bridge;
use tern_server::own::Own;

use harness::*;

const DISPATCH: &str = "orchestration.dispatchCommand";
const CLAUDE: &str = "claudeFake";
const ACP: &str = "acpFake";
const CLAUDE_AGENT: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/fake-claude.mjs"
);
const ACP_AGENT: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/fake-acp-agent.mjs"
);

fn read_only(db: &Path) -> Connection {
    Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap()
}

/// An executable named `name` in `bin` that runs `script` with Node, recording into `log`.
fn agent_command(bin: &Path, name: &str, node: &Path, script: &str, log: &Path) -> PathBuf {
    std::fs::create_dir_all(bin).unwrap();
    let command = bin.join(name);
    std::fs::write(
        &command,
        format!(
            "#!/bin/sh\nFAKE_CLAUDE_LOG='{0}' FAKE_ACP_LOG='{0}' exec '{1}' '{2}' \"$@\"\n",
            log.display(),
            node.display(),
            script
        ),
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&command, std::fs::Permissions::from_mode(0o755)).unwrap();
    command
}

fn settings(claude: &Path, acp: &Path, claude_home: &Path) -> Value {
    json!({
        "responseStreamingMode": "turn",
        "providerInstances": {
            CLAUDE: {
                "displayName": "Claude (fake)",
                "driver": "claudeAgent",
                "config": { "binaryPath": claude, "homePath": claude_home },
            },
            ACP: {
                "displayName": "ACP (fake)",
                "driver": "acpRegistry",
                "config": { "source": "local", "commandPath": acp, "commandArgs": [] },
            },
        },
    })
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

fn create_thread(thread: &str, instance: &str) -> Value {
    json!({
        "type": "thread.create",
        "commandId": format!("s-{thread}"),
        "threadId": thread,
        "projectId": "p-main",
        "title": format!("Thread {thread}"),
        "createdBy": "user",
        "creationSource": "web",
        "modelSelection": { "instanceId": instance, "model": if instance == CLAUDE { "claude-sonnet-4-6" } else { "default" } },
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

fn run_id(thread: &str, ordinal: usize) -> String {
    format!("run:thread:{thread}:ordinal:{ordinal}")
}

/// The Resume tern's client sends (`command::continue_run`).
fn resume(thread: &str, index: usize, ordinal: usize) -> Value {
    json!({
        "type": "message.dispatch",
        "commandId": format!("s-{thread}-resume{index}"),
        "threadId": thread,
        "messageId": format!("m-{thread}-resume{index}"),
        "text": "",
        "attachments": [],
        "createdBy": "user",
        "creationSource": "web",
        "dispatchMode": { "type": "start_immediately" },
        "manualContinuationOfRunId": run_id(thread, ordinal),
    })
}

fn stop(thread: &str) -> Value {
    json!({ "type": "thread.stop", "commandId": format!("s-{thread}-stop"), "threadId": thread })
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

/// The fake agents' records of one side.
fn records(log: &Path) -> Vec<Value> {
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect()
}

/// Runs the script and returns the answers.
async fn script(address: &str, db: &Path) -> Vec<Value> {
    let mut socket = open(address).await;
    let mut replies = Vec::new();
    let mut id = 100;
    let mut send = async |socket: &mut Socket, step: &str, payload: Value| {
        id += 1;
        let exit = call(socket, id, DISPATCH, &payload).await;
        replies.push(json!({ "step": step, "exit": exit }));
    };

    // A turn a usage limit stopped: a Resume that asks to queue is refused, a Resume goes on with
    // the provider's own resume, and a second Resume of the same run is refused, since a later
    // run ran.
    send(
        &mut socket,
        "create t-limit",
        create_thread("t-limit", CLAUDE),
    )
    .await;
    send(
        &mut socket,
        "message to t-limit",
        message("t-limit", 0, "Go on. LIMIT"),
    )
    .await;
    quiet(db, "t-limit", 1).await;
    let mut queued = resume("t-limit", 0, 1);
    queued["dispatchMode"] = json!({ "type": "queue_after_active" });
    send(&mut socket, "queued resume of t-limit", queued).await;
    send(&mut socket, "resume t-limit", resume("t-limit", 1, 1)).await;
    quiet(db, "t-limit", 2).await;
    send(&mut socket, "resume t-limit again", resume("t-limit", 2, 1)).await;
    quiet(db, "t-limit", 2).await;

    // A completed turn cannot be resumed.
    send(
        &mut socket,
        "create t-done",
        create_thread("t-done", CLAUDE),
    )
    .await;
    send(
        &mut socket,
        "message to t-done",
        message("t-done", 0, "Hello"),
    )
    .await;
    quiet(db, "t-done", 1).await;
    send(&mut socket, "resume t-done", resume("t-done", 0, 1)).await;
    quiet(db, "t-done", 1).await;

    // A long turn Stop interrupted, then resumed.
    send(
        &mut socket,
        "create t-stop",
        create_thread("t-stop", CLAUDE),
    )
    .await;
    send(
        &mut socket,
        "message to t-stop",
        message("t-stop", 0, "Work long. SLOW"),
    )
    .await;
    until(
        db,
        "never recorded the held turn's answer",
        "SELECT EXISTS (SELECT 1 FROM orchestration_v2_projection_turn_items \
           WHERE thread_id = ?1 AND type = 'assistant_message' AND status = 'completed' \
           AND json_extract(payload_json, '$.text') = 'WORKING')",
        "t-stop",
    )
    .await;
    send(&mut socket, "stop t-stop", stop("t-stop")).await;
    quiet(db, "t-stop", 1).await;
    send(&mut socket, "resume t-stop", resume("t-stop", 0, 1)).await;
    quiet(db, "t-stop", 2).await;

    // A provider that cannot resume natively: its turn holds, saying nothing, until Stop.
    send(&mut socket, "create t-acp", create_thread("t-acp", ACP)).await;
    send(
        &mut socket,
        "message to t-acp",
        message("t-acp", 0, "Go on. HOLD"),
    )
    .await;
    until(
        db,
        "never ran its turn",
        "SELECT EXISTS (SELECT 1 FROM orchestration_v2_projection_provider_turns \
           WHERE thread_id = ?1 AND status = 'running')",
        "t-acp",
    )
    .await;
    send(&mut socket, "stop t-acp", stop("t-acp")).await;
    quiet(db, "t-acp", 1).await;
    send(&mut socket, "resume t-acp", resume("t-acp", 0, 1)).await;
    quiet(db, "t-acp", 2).await;
    replies
}

const SESSION_STATUS: &str = "provider-session.updated";
const BACKGROUND_SETTLE: &str = "thread.background-work.settle";

/// Each event's sequence and stream version counted without the sessions' status events, which
/// land among a run's events by timing.
#[derive(Default)]
struct Apart {
    sequences: BTreeMap<i64, Option<i64>>,
    versions: BTreeMap<i64, Option<i64>>,
    before_session_status: BTreeMap<i64, i64>,
}

fn apart(db: &Connection) -> Apart {
    let rows: Vec<(i64, String, String)> = db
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
    let mut latest_by_stream = BTreeMap::new();
    for (sequence, kind, stream) in rows {
        if kind == SESSION_STATUS {
            apart.sequences.insert(sequence, None);
            apart.versions.insert(sequence, None);
            if let Some(&latest) = latest_by_stream.get(&stream) {
                apart.before_session_status.insert(sequence, latest);
            }
            continue;
        }
        apart.sequences.insert(sequence, Some(next));
        latest_by_stream.insert(stream.clone(), next);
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

/// An empty settlement records the latest event on its thread. The Claude session can
/// report its next startup phase on either side of that write. Compare the receipt at
/// its position among the other events on the thread, as with the event log itself.
fn receipts_apart(rows: Vec<String>, apart: &Apart) -> Vec<String> {
    rows.into_iter()
        .map(|row| {
            let mut receipt: Value = serde_json::from_str(&row).unwrap();
            if receipt["command_type"] == BACKGROUND_SETTLE && receipt["status"] == "accepted" {
                let raw = receipt["result_sequence"].as_i64().unwrap();
                let sequence = apart.sequences[&raw]
                    .or_else(|| apart.before_session_status.get(&raw).copied())
                    .expect("settlement receipt has no event on its thread");
                receipt["result_sequence"] = json!(sequence);
                return receipt.to_string();
            }
            row
        })
        .collect()
}

#[test]
fn settlement_receipt_keeps_its_position_among_run_events() {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(
        "CREATE TABLE orchestration_events (sequence INTEGER, event_type TEXT, stream_id TEXT);
         INSERT INTO orchestration_events VALUES
           (129, 'node.updated', 't-stop'),
           (130, 'provider-thread.updated', 't-stop'),
           (131, 'run.updated', 'other-thread'),
           (132, 'provider-session.updated', 't-stop'),
           (133, 'checkpoint.captured', 't-stop');",
    )
    .unwrap();
    let apart = apart(&db);
    let comparable_receipt = |raw| {
        receipts_apart(
            vec![
                json!({
                    "command_type": BACKGROUND_SETTLE,
                    "status": "accepted",
                    "result_sequence": raw,
                })
                .to_string(),
            ],
            &apart,
        )
    };
    assert_eq!(comparable_receipt(130), comparable_receipt(132));
    assert_ne!(comparable_receipt(129), comparable_receipt(132));
    assert_ne!(comparable_receipt(131), comparable_receipt(132));
    assert_ne!(comparable_receipt(133), comparable_receipt(132));
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs an installed upstream checkout and Node; see the file's comment"]
async fn differential() {
    let checkout = PathBuf::from(std::env::var("TERN_UPSTREAM_DIR").expect("TERN_UPSTREAM_DIR"));
    let node = PathBuf::from(std::env::var("TERN_NODE").expect("TERN_NODE"));
    let scratch = scratch_dir();
    let root = scratch.join("workspace");
    std::fs::create_dir_all(root.join("main")).unwrap();
    let upstream_log = scratch.join("agent-upstream.jsonl");
    let own_log = scratch.join("agent-own.jsonl");
    let command = |side: &str, name: &str, script: &str, log: &Path| {
        agent_command(
            &scratch.join(format!("agent-bin-{side}")),
            name,
            &node,
            script,
            log,
        )
    };
    let upstream_claude = command("upstream", "claude", CLAUDE_AGENT, &upstream_log);
    let upstream_acp = command("upstream", "fake-acp-agent", ACP_AGENT, &upstream_log);
    let own_claude = command("own", "claude", CLAUDE_AGENT, &own_log);
    let own_acp = command("own", "fake-acp-agent", ACP_AGENT, &own_log);
    let claude_home = scratch.join("claude-home");
    std::fs::create_dir_all(&claude_home).unwrap();
    let userdata = scratch.join("upstream/userdata");
    std::fs::create_dir_all(&userdata).unwrap();
    std::fs::write(
        userdata.join("settings.json"),
        settings(&upstream_claude, &upstream_acp, &claude_home).to_string(),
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
    let project = json!({ "type": "project.create", "commandId": "s-p-main", "projectId": "p-main", "title": "Main", "workspaceRoot": root.join("main") });
    let exit = call(&mut socket, 1, "projects.mutate", &project).await;
    assert_eq!(exit["_tag"], "Success", "{exit}");
    drop(socket);
    tokio::time::sleep(Duration::from_secs(1)).await;

    let own_base = scratch.join("own");
    harness::copy_database(&upstream_db, &own_base.join("userdata"));
    // Own mode's agents record apart from upstream's.
    let own_settings = settings_text(&upstream.base_dir)
        .unwrap()
        .replace(
            &*upstream_claude.to_string_lossy(),
            &own_claude.to_string_lossy(),
        )
        .replace(&*upstream_acp.to_string_lossy(), &own_acp.to_string_lossy());
    std::fs::write(own_base.join("userdata/settings.json"), own_settings).unwrap();

    let upstream_replies = script(&upstream_address, &upstream_db).await;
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
        return;
    }
    let (own, own_address): (Arc<Own>, String) = start_own(&own_base).await;
    own.attach_bridge(bridge_command(&node, &scratch));
    let own_replies = script(&own_address, own.db.path()).await;

    let upstream_apart = apart(&read_only(&upstream_db));
    let own_apart = apart(&read_only(own.db.path()));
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
                let mut rows = match table.as_str() {
                    "orchestration_events" => events_apart(rows, apart),
                    "orchestration_command_receipts" => receipts_apart(rows, apart),
                    _ => rows,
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
    // What the agents were sent: the prompts, and the resumes with how the CLI was told to pick
    // the turn up.
    let (upstream_records, own_records) = (records(&upstream_log), records(&own_log));
    assert!(
        upstream_records
            .iter()
            .any(|record| record["event"] == "resume"),
        "upstream resumed no turn: {upstream_records:?}"
    );
    // The generic ACP path's instructions name T3 Code in upstream's prompts where tern's name
    // tern.
    if upstream_records
        .iter()
        .map(|record| normalize(&record.to_string(), &root).replace("T3 Code", "tern"))
        .ne(own_records
            .iter()
            .map(|record| normalize(&record.to_string(), &root)))
    {
        differences.push(format!(
            "the agent's records differ: upstream {upstream_records:?}, own mode {own_records:?}"
        ));
    }
    eprintln!("{} differences", differences.len());
    for difference in &differences {
        eprintln!("  {difference}");
    }
    drop(upstream);
    assert!(differences.is_empty(), "{} differences", differences.len());
}
