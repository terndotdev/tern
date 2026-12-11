//! Delegated tasks on own mode's `/mcp` (`orchestrator_capabilities`, `delegate_task` and
//! `task_status`, part 1 of the delegation tools).
//!
//! `the_tools_act_only_for_a_running_thread` needs no Node: it checks what tern decides before a
//! delegation is written. An outside MCP client neither sees nor calls `delegate_task` and
//! `task_status`, and a thread's agent is refused a task in another project or environment, a
//! wait, an unknown task, and any task while its thread runs nothing.
//!
//! `differential` runs `fixtures/fake-claude.mjs` on Claude's adapter in a scratch upstream and
//! in own mode. A prompt that says DELEGATE makes the agent delegate a task through its
//! thread's credential, read it with `task_status` and retry the delegation with the same
//! `clientRequestId`, then keep its turn running; the child's task says SLOW, so its run keeps
//! running too. Once both runs run, the harness compares every table and the three answers.
//! The completion delivered to the parent and the parent's settle while a task runs are part 2,
//! so the script stops before either. Run it with an installed upstream checkout and Node:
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
    assert!(!names.contains(&"delegate_task".to_owned()), "{names:?}");
    assert!(!names.contains(&"task_status".to_owned()), "{names:?}");
    assert_eq!(
        outside
            .refusal("delegate_task", json!({ "task": "Survey" }))
            .await,
        "Tool 'delegate_task' not found"
    );

    let (token, _) = own.turns.mcp.issue("t-demo", "codex", false, false, false);
    let mut agent = McpClient::open(port(&address), &token).await;
    let names = agent.names().await;
    assert!(
        names.contains(&"delegate_task".to_owned()) && names.contains(&"task_status".to_owned())
    );
    for (arguments, code) in [
        (
            json!({ "task": "Survey", "target": { "projectId": "p-other" } }),
            "invalid_request",
        ),
        (
            json!({ "task": "Survey", "target": { "environmentId": "elsewhere" } }),
            "invalid_request",
        ),
        (
            json!({ "task": "Survey", "mode": "wait" }),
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
    assert_eq!(
        agent
            .refusal("task_status", json!({ "taskId": "node:none" }))
            .await,
        "task_not_found"
    );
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

/// Waits until the delegated child's run and the parent's both run, and the agent answered all
/// three tool calls.
async fn delegated(db: &Path, log: &Path) {
    let started = Instant::now();
    loop {
        let running: bool =
            Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
                .ok()
                .and_then(|connection| {
                    connection
                        .query_row(
                            "SELECT EXISTS (SELECT 1 FROM orchestration_v2_projection_runs \
                           WHERE thread_id LIKE 'thread:delegated-task:%' AND status = 'running') \
                         AND EXISTS (SELECT 1 FROM orchestration_v2_projection_runs \
                           WHERE thread_id = 't-del' AND status = 'running')",
                            [],
                            |row| row.get(0),
                        )
                        .optional()
                        .ok()
                        .flatten()
                })
                .unwrap_or(false);
        if running && tool_answers(log).len() == 3 {
            // Let the last snapshots land.
            tokio::time::sleep(Duration::from_millis(500)).await;
            return;
        }
        assert!(
            started.elapsed() < Duration::from_secs(120),
            "the delegation did not run"
        );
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

async fn script(address: &str, db: &Path, log: &Path) -> Vec<Value> {
    let mut socket = open(address).await;
    let create = json!({ "type": "thread.create", "commandId": "s-del", "threadId": "t-del", "projectId": "p-del", "title": "Delegating", "createdBy": "user", "creationSource": "web", "modelSelection": { "instanceId": INSTANCE, "model": "claude-sonnet-4-6" }, "runtimeMode": "full-access", "interactionMode": "default", "branch": null, "worktreePath": null });
    let message = json!({ "type": "message.dispatch", "commandId": "s-del-m0", "threadId": "t-del", "messageId": "m-del-0", "text": "Split the work. DELEGATE", "attachments": [], "createdBy": "user", "creationSource": "web", "dispatchMode": { "type": "start_immediately" }, "deliveryIntent": "auto" });
    let replies = vec![
        call(&mut socket, 1, DISPATCH, &create).await,
        call(&mut socket, 2, DISPATCH, &message).await,
    ];
    delegated(db, log).await;
    let mut answers = replies;
    answers.extend(tool_answers(log));
    answers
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
    // A running task's `next` says how its agent learns of the end. Upstream's completion wakes
    // the thread; own mode does not deliver completions until part 2, so its text differs.
    let next = regex::Regex::new(r#"\\"next\\":\\"[^\\]*\\""#).unwrap();
    let normalized = |answers: &[Value]| -> Vec<Value> {
        answers
            .iter()
            .map(|answer| {
                let text = next.replace_all(&answer.to_string(), "").into_owned();
                normalize_value(&serde_json::from_str(&text).unwrap(), &root)
            })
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
