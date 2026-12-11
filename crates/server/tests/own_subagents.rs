//! Own mode's provider-native subagents against upstream's: turns in which the agent runs a
//! subagent through Claude's `Agent` tool, a second message to a thread that holds one, a message
//! to the subagent's own thread, and Stop while a subagent runs, compared table by table, answer
//! by answer and item by item of `orchestration.subscribeThread`.
//!
//! The agent is `fixtures/fake-claude.mjs`, a stand-in for the Claude Code CLI that upstream's
//! Claude adapter drives through the Agent SDK and own mode's Claude adapter through its Node
//! pipe: a prompt that says SUBAGENT runs a subagent through the `Agent` tool (`task_started`, the
//! subagent's reply, the call's result), and HOLD-SUBAGENT leaves it running until Stop. No model
//! runs. `differential` starts a scratch upstream server with that instance, copies the database
//! once the projects exist, runs the same script through both, and compares:
//!
//! ```sh
//! TERN_UPSTREAM_DIR=<installed checkout> TERN_NODE=<node 26.13.1> \
//! TERN_HARNESS_DIR=<scratch dir> T3CODE_PROVIDER_COMMIT_BATCHING=false \
//!   cargo test -p tern-server --test own_subagents -- --ignored differential --nocapture
//! ```
//!
//! A session's status (`provider-session.updated`) is written by its pump as it arrives, while the
//! runs write the events before it on their own tasks, in upstream as in own mode, so where it
//! lands among them depends on timing: Stop's interrupt reports the restart the session needs
//! right after the turn's terminal. The comparison numbers the event log and the streams without
//! those events and checks them apart from the rest's order.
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

/// The threads, each in a project of its own so the agent's session ids differ.
const THREADS: &[&str] = &["sub", "wait"];

fn read_only(db: &Path) -> Connection {
    Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap()
}

/// The fake Claude Code, as the Claude instance's binary.
fn agent_command(scratch: &Path, node: &Path) -> PathBuf {
    let bin = scratch.join("agent-bin");
    std::fs::create_dir_all(&bin).unwrap();
    let command = bin.join("claude");
    std::fs::write(
        &command,
        format!(
            "#!/bin/sh\nexec '{}' '{}' \"$@\"\n",
            node.display(),
            Path::new(AGENT).display()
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
                "config": { "binaryPath": command, "homePath": claude_home },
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

/// Waits until the thread has `runs` runs, none under way, and its effects and subagents ran.
async fn quiet(db: &Path, thread: &str, runs: usize) {
    until(
        db,
        "did not settle",
        &format!(
            "SELECT (SELECT COUNT(*) FROM orchestration_v2_projection_runs WHERE thread_id = ?1) >= {runs} \
             AND NOT EXISTS (SELECT 1 FROM orchestration_v2_projection_runs WHERE thread_id = ?1 \
               AND status IN ('preparing', 'queued', 'starting', 'running', 'waiting')) \
             AND NOT EXISTS (SELECT 1 FROM orchestration_v2_effect_outbox WHERE thread_id = ?1 \
               AND status IN ('pending', 'running')) \
             AND NOT EXISTS (SELECT 1 FROM orchestration_v2_projection_subagents WHERE thread_id = ?1 \
               AND status IN ('pending', 'starting', 'running', 'waiting'))"
        ),
        thread,
    )
    .await;
    // Let the last snapshots and the session's status land.
    tokio::time::sleep(Duration::from_millis(500)).await;
}

/// The child thread a subagent of `thread` runs in.
fn child_thread(db: &Path, thread: &str) -> String {
    read_only(db)
        .query_row(
            "SELECT child_thread_id FROM orchestration_v2_projection_subagents \
             WHERE thread_id = ?1 AND child_thread_id IS NOT NULL ORDER BY subagent_id LIMIT 1",
            [thread],
            |row| row.get(0),
        )
        .unwrap()
}

/// Runs the script and returns the answers and each thread's stream.
async fn script(address: &str, db: &Path) -> (Vec<Value>, BTreeMap<String, Vec<Value>>) {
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
        watch_thread(address, "t-sub").await,
        watch_thread(address, "t-wait").await,
    ];

    // A turn that runs a subagent to its end, then another turn on the thread that holds it,
    // which names the finished subagent's thread to the provider.
    send(
        &mut socket,
        "message 0 to t-sub",
        message("t-sub", 0, "Survey the repository. SUBAGENT"),
    )
    .await;
    quiet(db, "t-sub", 1).await;
    send(
        &mut socket,
        "message 1 to t-sub",
        message("t-sub", 1, "Survey it again. SUBAGENT"),
    )
    .await;
    quiet(db, "t-sub", 2).await;
    // The subagent's own thread is the provider's, and takes no messages.
    let child = child_thread(db, "t-sub");
    send(
        &mut socket,
        "message to the subagent's thread",
        message(&child, 0, "Hello child"),
    )
    .await;

    // Stop while the subagent runs, then a turn after it.
    send(
        &mut socket,
        "message 0 to t-wait",
        message("t-wait", 0, "Survey and HOLD-SUBAGENT"),
    )
    .await;
    until(
        db,
        "ran no subagent",
        "SELECT EXISTS (SELECT 1 FROM orchestration_v2_projection_turn_items WHERE thread_id = ?1 \
           AND type = 'subagent' AND status = 'running') \
         AND EXISTS (SELECT 1 FROM orchestration_v2_projection_turn_items AS item \
           JOIN orchestration_v2_projection_subagents AS subagent \
             ON subagent.child_thread_id = item.thread_id \
           WHERE subagent.thread_id = ?1 AND item.type = 'assistant_message')",
        "t-wait",
    )
    .await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    send(
        &mut socket,
        "stop t-wait",
        json!({ "type": "thread.stop", "commandId": "c-wait-stop", "threadId": "t-wait" }),
    )
    .await;
    quiet(db, "t-wait", 1).await;
    send(
        &mut socket,
        "message 1 to t-wait",
        message("t-wait", 1, "Survey once more. SUBAGENT"),
    )
    .await;
    quiet(db, "t-wait", 2).await;

    for (thread, watcher) in ["t-sub", "t-wait"].into_iter().zip(watchers) {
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
    let renumbered: BTreeMap<i64, i64> = apart
        .sequences
        .iter()
        .filter_map(|(raw, sequence)| Some((*raw, (*sequence)?)))
        .collect();
    rows.into_iter()
        .map(|row| {
            let mut row: Value = serde_json::from_str(&row).unwrap();
            let sequence = row["sequence"].as_i64().unwrap();
            row["sequence"] = json!(apart.sequences[&sequence]);
            row["stream_version"] = json!(apart.versions[&sequence]);
            // A subagent's event that stores its prompt by reference names the event holding it.
            if let Some(payload) = renumbered_prompt(&row["payload_json"], &renumbered) {
                row["payload_json"] = json!(payload);
            }
            row.to_string()
        })
        .collect()
}

/// The command receipts with the sequence each names counted by [`apart`]: a refused command's
/// is the log's last when it was refused, which a session's status may have been.
fn receipts_apart(rows: Vec<String>, apart: &Apart) -> Vec<String> {
    rows.into_iter()
        .map(|row| {
            let mut row: Value = serde_json::from_str(&row).unwrap();
            if let Some(raw) = row["result_sequence"].as_i64() {
                let counted = apart
                    .sequences
                    .range(..=raw)
                    .filter_map(|(_, sequence)| *sequence)
                    .next_back();
                row["result_sequence"] = json!(counted);
            }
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
    let command = agent_command(&scratch, &node);
    let claude_home = scratch.join("claude-home");
    std::fs::create_dir_all(&claude_home).unwrap();
    let userdata = scratch.join("upstream/userdata");
    std::fs::create_dir_all(&userdata).unwrap();
    std::fs::write(
        userdata.join("settings.json"),
        settings(&command, &claude_home).to_string(),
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
    std::fs::write(
        own_base.join("userdata/settings.json"),
        settings_text(&upstream.base_dir).unwrap(),
    )
    .unwrap();

    let started = Instant::now();
    let (upstream_replies, upstream_streams) = script(&upstream_address, &upstream_db).await;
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
    let (own_replies, own_streams) = script(&own_address, own.db.path()).await;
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
