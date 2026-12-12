//! Delegated tasks on own mode's `/mcp` (`orchestrator_capabilities`, `delegate_task`,
//! `task_status` and `task_cancel`).
//!
//! `the_tools_act_only_for_a_running_thread` needs no Node: it checks what tern decides before a
//! delegation is written. An outside MCP client neither sees nor calls the task tools, and a
//! thread's agent is refused a task in another project or environment, an unknown task, and any
//! task while its thread runs nothing.
//!
//! `differential` runs `fixtures/fake-claude.mjs` on Claude's adapter in a scratch upstream and
//! in own mode, one thread at a time, and compares every table and the tools' answers:
//!
//! - DELEGATE: the agent delegates a task, reads it with `task_status`, retries the delegation
//!   with the same `clientRequestId`, and keeps its turn running; the child's task says SLOW,
//!   so its run keeps running too.
//! - DELEGATE-WAKE: the agent delegates and ends its turn; when the child answers, the task
//!   takes its result, the parent is woken with it, and the woken turn reads it with
//!   `task_status`, which acknowledges it.
//! - DELEGATE-WAIT: `mode: "wait"` holds the call until the child answers.
//! - DELEGATE-CANCEL: the agent cancels a running task with `task_cancel`; the child's turn is
//!   interrupted and the task ends with no wake.
//!
//! Run it with an installed upstream checkout and Node:
//!
//! ```sh
//! TERN_UPSTREAM_DIR=<installed checkout> TERN_NODE=<node 26.13.1> \
//! TERN_HARNESS_DIR=<scratch dir> T3CODE_PROVIDER_COMMIT_BATCHING=false \
//!   cargo test -p tern-server --test own_delegation -- --ignored differential --nocapture
//! ```

mod harness;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use rusqlite::{Connection, OptionalExtension};
use serde_json::{Value, json};
use tern_server::bridge;
use tern_server::own::access::{Client as AuthClient, Issue, SESSION_TTL_MS, STANDARD_SCOPES};

use harness::*;

const DISPATCH: &str = "orchestration.dispatchCommand";
const INSTANCE: &str = "claudeFake";
const AGENT: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/fake-claude.mjs"
);

/// How many bytes of the prompt a Claude session counted.
static BYTES_USED: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| regex::Regex::new(r#"bytesUsed(\\?"):\d+"#).unwrap());
/// A checkpoint's ref names its thread by a digest, and a delegated child's id holds the MCP
/// session's random id.
static CHECKPOINT_REF: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
    regex::Regex::new(r"refs/t3/orchestration-v2/checkpoints/[A-Za-z0-9_=-]+/").unwrap()
});

/// An MCP session on one server.
struct McpClient {
    port: u16,
    token: String,
    session: Option<String>,
    client: Client<hyper_util::client::legacy::connect::HttpConnector, Full<Bytes>>,
}

impl McpClient {
    async fn open(port: u16, token: &str) -> Self {
        let mut client = Self {
            port,
            token: token.to_owned(),
            session: None,
            client: Client::builder(TokioExecutor::new()).build_http(),
        };
        client
            .post(&json!({ "jsonrpc": "2.0", "id": 0, "method": "initialize", "params": { "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "harness", "version": "1" } } }))
            .await;
        client
            .post(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }))
            .await;
        client
    }

    async fn post(&mut self, message: &Value) -> Value {
        let mut request = hyper::Request::post(format!("http://127.0.0.1:{}/mcp", self.port))
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream")
            .header("authorization", format!("Bearer {}", self.token));
        if let Some(session) = &self.session {
            request = request
                .header("mcp-session-id", session)
                .header("mcp-protocol-version", "2025-06-18");
        }
        let request = request
            .body(Full::new(Bytes::from(message.to_string())))
            .unwrap();
        let response = self.client.request(request).await.unwrap();
        if let Some(session) = response.headers().get("mcp-session-id") {
            self.session = Some(session.to_str().unwrap().to_owned());
        }
        let body = response.into_body().collect().await.unwrap().to_bytes();
        serde_json::from_slice(&body).unwrap_or(Value::Null)
    }

    async fn names(&mut self) -> Vec<String> {
        let listed = self
            .post(&json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }))
            .await;
        listed["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["name"].as_str().unwrap().to_owned())
            .collect()
    }

    /// The failure code a tool answered with, or the JSON-RPC error's message.
    async fn refusal(&mut self, name: &str, arguments: Value) -> String {
        let answer = self
            .post(&json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": { "name": name, "arguments": arguments } }))
            .await;
        if let Some(message) = answer["error"]["message"].as_str() {
            return message.to_owned();
        }
        assert_eq!(answer["result"]["isError"], true, "{answer}");
        let text = answer["result"]["content"][0]["text"].as_str().unwrap();
        serde_json::from_str::<Value>(text).unwrap()["code"]
            .as_str()
            .unwrap()
            .to_owned()
    }
}

fn port(address: &str) -> u16 {
    address
        .trim_start_matches("ws://127.0.0.1:")
        .split('/')
        .next()
        .unwrap()
        .parse()
        .unwrap()
}

#[tokio::test]
async fn the_tools_act_only_for_a_running_thread() {
    let base = tempfile::tempdir().unwrap();
    let root = base.path().join("demo");
    std::fs::create_dir_all(&root).unwrap();
    let (own, address) = start_own(base.path()).await;
    let mut socket = open(&address).await;
    let project = json!({ "type": "project.create", "commandId": "s-p", "projectId": "p-demo", "title": "Demo", "workspaceRoot": root });
    assert_eq!(
        call(&mut socket, 1, "projects.mutate", &project).await["_tag"],
        "Success"
    );
    let thread = json!({ "type": "thread.create", "commandId": "s-t", "threadId": "t-demo", "projectId": "p-demo", "title": "Demo", "createdBy": "user", "creationSource": "web", "modelSelection": { "instanceId": "codex", "model": "gpt-5.5" }, "runtimeMode": "auto", "interactionMode": "default", "branch": null, "worktreePath": null });
    assert_eq!(
        call(&mut socket, 2, DISPATCH, &thread).await["_tag"],
        "Success"
    );

    // An outside client lists the capabilities but neither sees nor calls the task tools.
    let scopes: Vec<String> = STANDARD_SCOPES.iter().map(|&scope| scope.into()).collect();
    let issued = own
        .access
        .issue(
            &Issue {
                subject: tern_server::auth::MCP_CLIENT_SUBJECT,
                scopes: &scopes,
                method: "bearer-access-token",
                ttl_ms: SESSION_TTL_MS,
                renewal_window_ms: None,
                proof_key: None,
                client: &AuthClient::default(),
            },
            jiff::Timestamp::now().as_millisecond(),
        )
        .unwrap();
    let mut outside = McpClient::open(port(&address), &issued.token).await;
    let names = outside.names().await;
    assert!(names.contains(&"orchestrator_capabilities".to_owned()));
    for hidden in ["delegate_task", "task_status", "task_cancel"] {
        assert!(!names.contains(&hidden.to_owned()), "{names:?}");
    }
    assert_eq!(
        outside
            .refusal("delegate_task", json!({ "task": "Survey" }))
            .await,
        "Tool 'delegate_task' not found"
    );

    let (token, _) = own.turns.mcp.issue("t-demo", "codex", false, false, false);
    let mut agent = McpClient::open(port(&address), &token).await;
    let names = agent.names().await;
    for tool in ["delegate_task", "task_status", "task_cancel"] {
        assert!(names.contains(&tool.to_owned()), "{names:?}");
    }
    for (arguments, code) in [
        (
            json!({ "task": "Survey", "target": { "projectId": "p-other" } }),
            "invalid_request",
        ),
        (
            json!({ "task": "Survey", "target": { "environmentId": "elsewhere" } }),
            "invalid_request",
        ),
        // The thread runs nothing, so its agent cannot be delegating.
        (json!({ "task": "Survey" }), "parent_not_active"),
    ] {
        assert_eq!(
            agent.refusal("delegate_task", arguments.clone()).await,
            code,
            "{arguments}"
        );
    }
    for tool in ["task_status", "task_cancel"] {
        assert_eq!(
            agent.refusal(tool, json!({ "taskId": "node:none" })).await,
            "task_not_found"
        );
    }
    let capabilities = agent
        .post(&json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": { "name": "orchestrator_capabilities", "arguments": {} } }))
        .await;
    let capabilities = &capabilities["result"]["structuredContent"];
    assert_eq!(capabilities["parentThreadId"], "t-demo");
    assert_eq!(capabilities["runtimeMode"], "auto");
    // Nothing was written for the refused delegations.
    let tasks: i64 = Connection::open(own.db.path())
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM orchestration_v2_projection_subagents",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(tasks, 0);
}

/// The fake Claude Code, as the Claude instance's binary, logging to `log`.
fn agent_command(scratch: &Path, node: &Path, log: &Path) -> PathBuf {
    let bin = scratch.join("agent-bin");
    std::fs::create_dir_all(&bin).unwrap();
    let command = bin.join("claude");
    std::fs::write(
        &command,
        format!(
            "#!/bin/sh\nFAKE_CLAUDE_LOG='{}' exec '{}' '{}' \"$@\"\n",
            log.display(),
            node.display(),
            Path::new(AGENT).display()
        ),
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&command, std::fs::Permissions::from_mode(0o755)).unwrap();
    command
}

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

/// Waits until `sql` holds in the database and the agent answered `answers` tool calls.
async fn until(db: &Path, log: &Path, sql: &str, answers: usize, what: &str) {
    let started = Instant::now();
    loop {
        let holds: bool =
            Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
                .ok()
                .and_then(|connection| {
                    connection
                        .query_row(sql, [], |row| row.get(0))
                        .optional()
                        .ok()
                        .flatten()
                })
                .unwrap_or(false);
        if holds && tool_answers(log).len() >= answers {
            // Let the last snapshots and effects land.
            tokio::time::sleep(Duration::from_millis(1500)).await;
            return;
        }
        assert!(started.elapsed() < Duration::from_secs(120), "{what}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

fn tool_answers(log: &Path) -> Vec<Value> {
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|entry| entry["event"] == "tool")
        .collect()
}

/// Creates `thread` and sends it `text`.
async fn start(socket: &mut Socket, id: u64, thread: &str, text: &str) -> Vec<Value> {
    let create = json!({ "type": "thread.create", "commandId": format!("s-{thread}"), "threadId": thread, "projectId": "p-del", "title": "Delegating", "createdBy": "user", "creationSource": "web", "modelSelection": { "instanceId": INSTANCE, "model": "claude-sonnet-4-6" }, "runtimeMode": "full-access", "interactionMode": "default", "branch": null, "worktreePath": null });
    let message = json!({ "type": "message.dispatch", "commandId": format!("s-{thread}-m0"), "threadId": thread, "messageId": format!("m-{thread}-0"), "text": text, "attachments": [], "createdBy": "user", "creationSource": "web", "dispatchMode": { "type": "start_immediately" }, "deliveryIntent": "auto" });
    vec![
        call(socket, id, DISPATCH, &create).await,
        call(socket, id + 1, DISPATCH, &message).await,
    ]
}

/// The child threads of `thread`'s tasks, in SQL.
fn task_of(thread: &str) -> String {
    format!(
        "SELECT 1 FROM orchestration_v2_projection_subagents WHERE thread_id = '{thread}' AND origin = 'app_owned'"
    )
}

async fn script(address: &str, db: &Path, log: &Path) -> Vec<Value> {
    let mut socket = open(address).await;
    let mut answers = start(&mut socket, 1, "t-del", "Split the work. DELEGATE").await;
    until(
        db,
        log,
        "SELECT EXISTS (SELECT 1 FROM orchestration_v2_projection_runs \
           WHERE thread_id LIKE 'thread:delegated-task:%' AND status = 'running') \
         AND EXISTS (SELECT 1 FROM orchestration_v2_projection_runs \
           WHERE thread_id = 't-del' AND status = 'running')",
        3,
        "the delegation did not run",
    )
    .await;
    answers.extend(start(&mut socket, 3, "t-wake", "Split the work. DELEGATE-WAKE").await);
    until(
        db,
        log,
        &format!(
            "SELECT (SELECT COUNT(*) FROM orchestration_v2_projection_runs \
               WHERE thread_id = 't-wake' AND status = 'completed') = 2 \
             AND EXISTS ({} AND completion_delivery_state = 'acknowledged') \
             AND NOT EXISTS (SELECT 1 FROM orchestration_v2_projection_runs \
               WHERE thread_id = 't-wake' \
                 AND json_type(payload_json, '$.delegatedCompletion.delivery') = 'object')",
            task_of("t-wake")
        ),
        5,
        "the completion did not wake the parent",
    )
    .await;
    answers.extend(start(&mut socket, 5, "t-wait", "Split the work. DELEGATE-WAIT").await);
    until(
        db,
        log,
        &format!(
            "SELECT EXISTS (SELECT 1 FROM orchestration_v2_projection_runs \
               WHERE thread_id = 't-wait' AND status = 'completed') \
             AND EXISTS ({} AND completion_delivery_state = 'acknowledged')",
            task_of("t-wait")
        ),
        6,
        "the wait did not return the result",
    )
    .await;
    answers.extend(
        start(
            &mut socket,
            7,
            "t-cancel",
            "Split the work. DELEGATE-CANCEL",
        )
        .await,
    );
    until(
        db,
        log,
        &format!(
            "SELECT EXISTS (SELECT 1 FROM orchestration_v2_projection_runs \
               WHERE thread_id = 't-cancel' AND status = 'completed') \
             AND EXISTS ({} AND status = 'interrupted')",
            task_of("t-cancel")
        ),
        9,
        "the cancel did not end the task",
    )
    .await;
    answers.extend(tool_answers(log));
    answers
}

/// The events with a finished child's automatic settle placed after its last run's checkpoint
/// capture when the two meet in its stream. Upstream sweeps the child on its session's release
/// and again on the capture's run update, so whether it settles before the capture or after it
/// depends on how long the capture takes; own mode waits for the capture.
fn settled_after_capture(rows: Vec<String>) -> Vec<String> {
    let mut events: Vec<Value> = rows
        .iter()
        .map(|row| serde_json::from_str(row).unwrap())
        .collect();
    let command = |event: &Value| event["command_id"].as_str().unwrap_or_default().to_owned();
    let mut streams: std::collections::BTreeMap<String, Vec<usize>> = Default::default();
    for (index, event) in events.iter().enumerate() {
        if event["stream_version"].is_i64() {
            let stream = event["stream_id"].as_str().unwrap_or_default().to_owned();
            streams.entry(stream).or_default().push(index);
        }
    }
    for mut indices in streams.into_values() {
        indices.sort_by_key(|&index| events[index]["stream_version"].as_i64());
        let Some(at) = indices.iter().position(|&index| {
            events[index]["event_type"] == "thread.settled"
                && command(&events[index]).starts_with("server:auto-settle:")
        }) else {
            continue;
        };
        let capture = indices[at + 1..]
            .iter()
            .take_while(|&&index| {
                command(&events[index]).starts_with("command:effect:checkpoint.capture:")
            })
            .count();
        if capture == 0 {
            continue;
        }
        let window = &indices[at..=at + capture];
        let versions: Vec<Value> = window
            .iter()
            .map(|&index| events[index]["stream_version"].clone())
            .collect();
        let reordered: Vec<usize> = window[1..].iter().copied().chain([window[0]]).collect();
        for (index, version) in reordered.into_iter().zip(versions) {
            events[index]["stream_version"] = version;
        }
    }
    events.iter().map(Value::to_string).collect()
}

/// The events with the event a subagent's `promptSequence` names given by its place in its own
/// thread's stream, which does not depend on how the parent's and the child's events interleave.
fn in_own_stream(rows: Vec<String>) -> Vec<String> {
    let events: Vec<Value> = rows
        .iter()
        .map(|row| serde_json::from_str(row).unwrap())
        .collect();
    let places: std::collections::BTreeMap<i64, String> = events
        .iter()
        .filter_map(|event| {
            Some((
                event["sequence"].as_i64()?,
                format!(
                    "{}#{}",
                    event["stream_id"].as_str()?,
                    event["stream_version"]
                ),
            ))
        })
        .collect();
    events
        .into_iter()
        .map(|mut event| {
            let payload = event["payload_json"]
                .as_str()
                .and_then(|payload| serde_json::from_str::<Value>(payload).ok());
            if let Some(mut payload) = payload
                && let Some(sequence) = payload.get("promptSequence").and_then(Value::as_i64)
            {
                payload["promptSequence"] = json!(places.get(&sequence));
                event["payload_json"] = json!(payload.to_string());
            }
            event.to_string()
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs an installed upstream checkout and Node; see the file's comment"]
async fn differential() {
    let checkout = PathBuf::from(std::env::var("TERN_UPSTREAM_DIR").expect("TERN_UPSTREAM_DIR"));
    let node = PathBuf::from(std::env::var("TERN_NODE").expect("TERN_NODE"));
    let scratch = scratch_dir();
    let root = scratch.join("workspace");
    std::fs::create_dir_all(root.join("del")).unwrap();
    let log = scratch.join("fake-claude.jsonl");
    let command = agent_command(&scratch, &node, &log);
    let claude_home = scratch.join("claude-home");
    std::fs::create_dir_all(&claude_home).unwrap();
    let userdata = scratch.join("upstream/userdata");
    std::fs::create_dir_all(&userdata).unwrap();
    let settings = json!({
        "responseStreamingMode": "turn",
        "providerInstances": {
            INSTANCE: {
                "displayName": "Claude (fake)",
                "driver": "claudeAgent",
                "config": { "binaryPath": command, "homePath": claude_home },
            },
        },
    });
    std::fs::write(userdata.join("settings.json"), settings.to_string()).unwrap();
    let path = format!("{}:/usr/bin:/bin", node.parent().unwrap().display());
    let upstream = start_upstream_with(&checkout, &node, &scratch, &[("PATH", path)]);
    let upstream_db = upstream.base_dir.join("userdata/statev2.sqlite");
    let upstream_address = format!(
        "ws://127.0.0.1:{}/ws?orchestrationProtocol=2#{}",
        upstream.port, upstream.token
    );
    let mut socket = open(&upstream_address).await;
    let project = json!({ "type": "project.create", "commandId": "s-p-del", "projectId": "p-del", "title": "del", "workspaceRoot": root.join("del") });
    assert_eq!(
        call(&mut socket, 1, "projects.mutate", &project).await["_tag"],
        "Success"
    );
    drop(socket);
    tokio::time::sleep(Duration::from_secs(1)).await;
    let own_base = scratch.join("own");
    harness::copy_database(&upstream_db, &own_base.join("userdata"));
    for file in ["secrets/server-signing-key.bin", "environment-id"] {
        let from = upstream.base_dir.join("userdata").join(file);
        if from.exists() {
            let to = own_base.join("userdata").join(file);
            std::fs::create_dir_all(to.parent().unwrap()).unwrap();
            std::fs::copy(from, to).unwrap();
        }
    }
    std::fs::write(
        own_base.join("userdata/settings.json"),
        settings_text(&upstream.base_dir).unwrap(),
    )
    .unwrap();

    let upstream_answers = script(&upstream_address, &upstream_db, &log).await;
    std::fs::rename(&log, scratch.join("fake-claude.upstream.jsonl")).unwrap();
    let (own, own_address) = start_own(&own_base).await;
    own.attach_bridge(bridge_command(&node, &scratch));
    // A finished child settles as upstream settles it, at once.
    own.settle_threads_automatically();
    own.follow_delegations();
    let own_answers = script(&own_address, own.db.path(), &log).await;

    let comparable = |db: &Path| -> std::collections::BTreeMap<String, Vec<String>> {
        dump(db, &root, None)
            .into_iter()
            .map(|(table, rows)| {
                let mut rows: Vec<String> = rows
                    .into_iter()
                    .filter(|row| !row.contains(r#""projection_name":"event-log-prune-mark""#))
                    // tern's note on a message another thread's agent sent names no product,
                    // so the prompt the child's provider counts is shorter than upstream's.
                    .map(|row| BYTES_USED.replace_all(&row, "bytesUsed$1").into_owned())
                    .map(|row| {
                        CHECKPOINT_REF
                            .replace_all(&row, "refs/t3/orchestration-v2/checkpoints/<thread>/")
                            .into_owned()
                    })
                    .collect();
                if table == "orchestration_events" {
                    rows = settled_after_capture(in_own_stream(session_status_apart(rows)));
                }
                // A receipt's sequence counts every thread's events, which the parent and the
                // child write side by side.
                if table == "orchestration_command_receipts" {
                    rows = rows
                        .into_iter()
                        .map(|row| {
                            let mut row: Value = serde_json::from_str(&row).unwrap();
                            row["result_sequence"] = Value::Null;
                            row.to_string()
                        })
                        .collect();
                }
                let mut rows: Vec<String> = rows
                    .into_iter()
                    .map(|row| {
                        // The parent's and the child's turns write side by side, so where one
                        // thread's event lands among the other's depends on timing: each event
                        // is compared by its place in its own thread's stream.
                        if table != "orchestration_events" {
                            return row;
                        }
                        let mut row: Value = serde_json::from_str(&row).unwrap();
                        row.as_object_mut().unwrap().remove("sequence");
                        row.to_string()
                    })
                    .collect();
                rows.sort();
                (table, rows)
            })
            .collect()
    };
    let upstream_tables = comparable(&upstream_db);
    let own_tables = comparable(own.db.path());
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
    let normalized = |answers: &[Value]| -> Vec<Value> {
        answers
            .iter()
            .map(|answer| normalize_value(answer, &root))
            .collect()
    };
    differences.extend(reply_differences(
        &normalized(&upstream_answers),
        &normalized(&own_answers),
    ));
    eprintln!("{} differences", differences.len());
    for difference in &differences {
        eprintln!("  {difference}");
    }
    drop(upstream);
    assert!(differences.is_empty(), "{} differences", differences.len());
}
