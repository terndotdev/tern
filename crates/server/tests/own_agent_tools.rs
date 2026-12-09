//! Own mode's MCP tool server (`/mcp`) against upstream's, for the toolkits it serves.
//!
//! `differential` seeds a scratch upstream with a project and threads, copies its database, its
//! session signing key and its environment id to own mode, which runs the bridge, and sends the
//! same MCP requests to both with one MCP client session (`t3 auth session issue --subject
//! mcp-client`): the handshake, the tool list, and the pull request link tools, including the
//! refusals. It compares the answers and every table. Neither side reaches a forge, a model or
//! the developer's logins: every home's shell profiles pin `PATH`. Run it with an installed
//! upstream checkout and Node:
//!
//! ```sh
//! TERN_UPSTREAM_DIR=<installed checkout> TERN_NODE=<node 26.13.1> TERN_HARNESS_DIR=<scratch dir> \
//!   cargo test -p tern-server --test own_agent_tools -- --ignored differential --nocapture
//! ```

mod harness;

use std::path::{Path, PathBuf};
use std::process::Command;

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use serde_json::{Value, json};
use tern_server::bridge;
use tern_server::own;

use harness::*;

const PROFILES: &[&str] = &[
    ".zshenv",
    ".zprofile",
    ".zshrc",
    ".zlogin",
    ".bash_profile",
    ".profile",
    ".bashrc",
];

/// The tools own mode serves, which its list holds and no other.
const SERVED: &[&str] = &[
    "link_pull_request",
    "link_pull_requests",
    "unlink_pull_request",
    "unlink_pull_requests",
    "list_thread_pull_requests",
    "watch_pull_request",
    "unwatch_pull_request",
    "t3_thread_list",
    "t3_thread_read",
    "t3_thread_send",
    "t3_thread_wait",
    "t3_thread_organize",
    "t3_thread_launch",
];

/// A scratch home whose shell profiles keep `PATH` to `path`.
fn pinned_home(home: &Path, path: &str) {
    std::fs::create_dir_all(home).unwrap();
    for profile in PROFILES {
        std::fs::write(home.join(profile), format!("export PATH='{path}'\n")).unwrap();
    }
}

fn bridge_command(node: &Path, checkout: &Path, scratch: &Path) -> bridge::Command {
    let home = scratch.join("bridge-home");
    let tmp = scratch.join("bridge-tmp");
    std::fs::create_dir_all(&tmp).unwrap();
    let path = format!("{}:/usr/bin:/bin", node.parent().unwrap().display());
    pinned_home(&home, &path);
    let mut command = own::source_bridge(node, checkout)
        .env("HOME", &home)
        .env("PATH", path)
        .env("SHELL", login_shell())
        .env("TMPDIR", &tmp);
    command.clear_env = true;
    command
}

/// An MCP session on one server: `initialize`, then requests with its session id.
struct McpClient {
    port: u16,
    token: String,
    session: Option<String>,
    client: Client<hyper_util::client::legacy::connect::HttpConnector, Full<Bytes>>,
}

impl McpClient {
    fn new(port: u16, token: &str) -> Self {
        Self {
            port,
            token: token.to_owned(),
            session: None,
            client: Client::builder(TokioExecutor::new()).build_http(),
        }
    }

    /// Posts one message; the status and the JSON body, `null` for none.
    async fn post(&mut self, message: &Value, headers: &[(&str, &str)]) -> (u16, Value) {
        let mut request = hyper::Request::post(format!("http://127.0.0.1:{}/mcp", self.port))
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream");
        if !self.token.is_empty() {
            request = request.header("authorization", format!("Bearer {}", self.token));
        }
        if let Some(session) = &self.session {
            request = request
                .header("mcp-session-id", session)
                .header("mcp-protocol-version", "2025-06-18");
        }
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let request = request
            .body(Full::new(Bytes::from(message.to_string())))
            .unwrap();
        let response = self.client.request(request).await.unwrap();
        let status = response.status().as_u16();
        if let Some(session) = response.headers().get("mcp-session-id") {
            self.session = Some(session.to_str().unwrap().to_owned());
        }
        let body = response.into_body().collect().await.unwrap().to_bytes();
        let body = if body.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&body).unwrap_or_else(|_| json!(String::from_utf8_lossy(&body)))
        };
        (status, body)
    }

    async fn open(&mut self) -> Value {
        let (_, initialized) = self
            .post(
                &json!({ "jsonrpc": "2.0", "id": 0, "method": "initialize", "params": { "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "harness", "version": "1" } } }),
                &[],
            )
            .await;
        let (status, _) = self
            .post(
                &json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
                &[],
            )
            .await;
        assert_eq!(status, 202, "port {}: {initialized}", self.port);
        initialized
    }

    async fn call(&mut self, id: u64, name: &str, arguments: Value) -> Value {
        self.post(
            &json!({ "jsonrpc": "2.0", "id": id, "method": "tools/call", "params": { "name": name, "arguments": arguments } }),
            &[],
        )
        .await
        .1
    }
}

/// The tool calls both servers answer, in order.
fn script() -> Vec<(&'static str, Value)> {
    let pr = |number: u32| format!("https://github.com/acme/demo/pull/{number}");
    vec![
        ("list_thread_pull_requests", json!({ "threadId": "t-a" })),
        (
            "link_pull_request",
            json!({ "threadId": "t-a", "url": pr(12) }),
        ),
        (
            "link_pull_request",
            json!({ "threadId": "t-a", "url": pr(12) }),
        ),
        (
            "link_pull_requests",
            json!({ "threadId": "t-a", "urls": [pr(13), pr(12), "not a url", "https://gitlab.com/acme/demo/-/merge_requests/4"] }),
        ),
        ("list_thread_pull_requests", json!({ "threadId": "t-a" })),
        (
            "list_thread_pull_requests",
            json!({ "threadId": "t-a", "states": ["merged"] }),
        ),
        (
            "unlink_pull_request",
            json!({ "threadId": "t-a", "url": pr(13) }),
        ),
        (
            "unlink_pull_request",
            json!({ "threadId": "t-a", "url": pr(13) }),
        ),
        (
            "unlink_pull_requests",
            json!({ "threadId": "t-a", "states": ["open"] }),
        ),
        ("list_thread_pull_requests", json!({ "threadId": "t-a" })),
        // Refusals: a thread above the client's modes, a missing one, none named, a number
        // without a known remote, an unknown argument and an unknown tool.
        (
            "link_pull_request",
            json!({ "threadId": "t-full", "url": pr(1) }),
        ),
        (
            "link_pull_request",
            json!({ "threadId": "t-missing", "url": pr(1) }),
        ),
        ("link_pull_request", json!({ "url": pr(1) })),
        (
            "link_pull_request",
            json!({ "threadId": "t-a", "repository": "acme/demo", "number": 5 }),
        ),
        (
            "link_pull_request",
            json!({ "threadId": "t-a", "url": "https://example.com/x" }),
        ),
        (
            "link_pull_request",
            json!({ "threadId": "t-a", "bogus": 1 }),
        ),
        (
            "list_thread_pull_requests",
            json!({ "threadId": "t-a", "cursor": "zzz" }),
        ),
        ("no_such_tool", json!({})),
    ]
}

/// The JSON-RPC answers of one server, with what differs by run taken out.
async fn run(client: &mut McpClient, root: &Path) -> Vec<Value> {
    let mut replies = vec![client.open().await];
    let (_, ping) = client
        .post(&json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" }), &[])
        .await;
    replies.push(ping);
    for (index, (name, arguments)) in script().into_iter().enumerate() {
        replies.push(client.call(index as u64 + 10, name, arguments).await);
    }
    replies
        .iter()
        .map(|reply| normalize_value(reply, root))
        .collect()
}

/// Replays the pinned upstream tool catalog without Node, the bridge or a provider process.
#[tokio::test]
async fn recorded_tool_catalog() {
    let base = tempfile::tempdir().unwrap();
    let (own, address) = start_own(base.path()).await;
    let port = address
        .trim_start_matches("ws://127.0.0.1:")
        .split('/')
        .next()
        .unwrap()
        .parse()
        .unwrap();
    let (token, _) = own
        .turns
        .mcp
        .issue("recorded-catalog", "codex", false, true);
    let mut client = McpClient::new(port, &token);
    client.open().await;
    let list = json!({ "jsonrpc": "2.0", "id": 5, "method": "tools/list" });
    let recorded: Value = serde_json::from_str(include_str!(
        "../../server-agent-tools/fixtures/tools-list.json"
    ))
    .unwrap();
    let recorded = recorded.as_array().unwrap();
    for (header, deferred) in [
        (vec![], false),
        (vec![("t3-tool-exposure", "deferred-proxy")], true),
    ] {
        let expected = recorded
            .iter()
            .filter(|tool| {
                let name = tool["name"].as_str().unwrap();
                matches!(name, "tool_call" | "tool_search") == deferred
            })
            .collect::<Vec<_>>();
        let (status, reply) = client.post(&list, &header).await;
        assert_eq!(status, 200, "{reply}");
        assert!(same_text(&reply["result"]["tools"], &json!(expected)));
    }
    own.turns.mcp.revoke_thread("recorded-catalog");
    assert_eq!(client.post(&list, &[]).await.0, 401);
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs an installed upstream checkout and Node"]
async fn differential() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(std::env::var("RUST_LOG").unwrap_or_else(|_| "warn".to_owned()))
        .with_writer(std::io::stderr)
        .try_init();
    let checkout = PathBuf::from(std::env::var("TERN_UPSTREAM_DIR").expect("TERN_UPSTREAM_DIR"));
    let node = PathBuf::from(std::env::var("TERN_NODE").expect("TERN_NODE"));
    let scratch = scratch_dir();
    let root = scratch.join("workspace");
    std::fs::create_dir_all(root.join("demo")).unwrap();
    let path = format!("{}:/usr/bin:/bin", node.parent().unwrap().display());
    pinned_home(&scratch.join("upstream-home"), &path);
    let upstream = start_upstream_with(&checkout, &node, &scratch, &[("PATH", path.clone())]);
    let upstream_db = upstream.base_dir.join("userdata/statev2.sqlite");

    let mut socket = connect(
        &format!(
            "ws://127.0.0.1:{}/ws?orchestrationProtocol=2",
            upstream.port
        ),
        &upstream.token,
    )
    .await;
    let project = json!({ "type": "project.create", "commandId": "s-p", "projectId": "p-demo", "title": "Demo", "workspaceRoot": root.join("demo") });
    assert_eq!(
        call(&mut socket, 1, "projects.mutate", &project).await["_tag"],
        "Success"
    );
    for (id, thread, mode) in [
        (2, "t-a", "approval-required"),
        (3, "t-full", "full-access"),
    ] {
        let create = json!({ "type": "thread.create", "commandId": format!("s-{thread}"), "threadId": thread, "projectId": "p-demo", "title": thread, "createdBy": "user", "creationSource": "web", "modelSelection": { "instanceId": "codex", "model": "gpt-5.5" }, "runtimeMode": mode, "interactionMode": "default", "branch": null, "worktreePath": null });
        assert_eq!(
            call(&mut socket, id, "orchestration.dispatchCommand", &create).await["_tag"],
            "Success"
        );
    }
    let output = Command::new(&node)
        .current_dir(&checkout)
        .env("HOME", scratch.join("upstream-home"))
        .env("PATH", &path)
        .env_remove("T3CODE_HOME")
        .args([
            "apps/server/src/bin.ts",
            "auth",
            "session",
            "issue",
            "--subject",
            "mcp-client",
            "--token-only",
            "--base-dir",
        ])
        .arg(&upstream.base_dir)
        .output()
        .unwrap();
    assert!(output.status.success(), "an MCP client session is issued");
    let token = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(str::trim)
        .rfind(|line| line.starts_with("ey"))
        .expect("a session token")
        .to_owned();
    tokio::time::sleep(std::time::Duration::from_secs(1)).await;

    let own_base = scratch.join("own");
    harness::copy_database(&upstream_db, &own_base.join("userdata"));
    for file in ["secrets/server-signing-key.bin", "environment-id"] {
        let to = own_base.join("userdata").join(file);
        std::fs::create_dir_all(to.parent().unwrap()).unwrap();
        std::fs::copy(upstream.base_dir.join("userdata").join(file), to).unwrap();
    }
    if let Some(settings) = settings_text(&upstream.base_dir) {
        std::fs::write(own_base.join("userdata/settings.json"), settings).unwrap();
    }
    let (own, own_address) = start_own(&own_base).await;
    own.attach_bridge(bridge_command(&node, &checkout, &scratch));
    let own_port: u16 = own_address
        .trim_start_matches("ws://127.0.0.1:")
        .split('/')
        .next()
        .unwrap()
        .parse()
        .unwrap();

    let mut upstream_client = McpClient::new(upstream.port, &token);
    let mut own_client = McpClient::new(own_port, &token);
    let mut differences = Vec::new();

    // The tool list: own mode's entries are upstream's, for the tools it serves.
    let list = json!({ "jsonrpc": "2.0", "id": 5, "method": "tools/list" });
    upstream_client.open().await;
    own_client.open().await;
    let upstream_tools = upstream_client.post(&list, &[]).await.1["result"]["tools"].clone();
    let own_tools = own_client.post(&list, &[]).await.1["result"]["tools"].clone();
    let names: Vec<&str> = own_tools
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    if names != SERVED {
        differences.push(format!("own mode lists {names:?}"));
    }
    for tool in own_tools.as_array().unwrap() {
        let upstream_tool = upstream_tools
            .as_array()
            .unwrap()
            .iter()
            .find(|candidate| candidate["name"] == tool["name"]);
        if upstream_tool.is_none_or(|upstream_tool| !same_text(upstream_tool, tool)) {
            differences.push(format!("tool {} differs", tool["name"]));
        }
    }

    // Credentials: none, a wrong one and a browser origin are refused as upstream refuses them.
    for (token, headers) in [
        ("", vec![]),
        ("not-a-token", vec![]),
        (token.as_str(), vec![("origin", "https://example.com")]),
    ] {
        let ping = json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" });
        let upstream_answer = McpClient::new(upstream.port, token)
            .post(&ping, &headers)
            .await;
        let own_answer = McpClient::new(own_port, token).post(&ping, &headers).await;
        // Own mode names tern where upstream names its app (PR 16b).
        let upstream_answer = (
            upstream_answer.0,
            serde_json::from_str::<Value>(
                &upstream_answer.1.to_string().replace("T3 Code", "tern"),
            )
            .unwrap(),
        );
        if upstream_answer != own_answer {
            differences.push(format!(
                "refusal {token:?}: {upstream_answer:?} and {own_answer:?}"
            ));
        }
    }

    let upstream_replies = run(&mut McpClient::new(upstream.port, &token), &root).await;
    let own_replies = run(&mut McpClient::new(own_port, &token), &root).await;
    differences.extend(reply_differences(&upstream_replies, &own_replies));
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    let tables: &[&str] = &[
        "orchestration_events",
        "orchestration_command_receipts",
        "orchestration_v2_projection_threads",
    ];
    differences.extend(table_differences(
        &dump(&upstream_db, &root, Some(tables)),
        &dump(own.db.path(), &root, Some(tables)),
    ));

    // A thread's own credential (own mode alone): its tools act for its thread, refuse a write
    // while the thread runs nothing, and stop once the thread's credentials are revoked.
    let (thread_token, _) = own.turns.mcp.issue("t-a", "codex", false, false);
    let mut thread_client = McpClient::new(own_port, &thread_token);
    thread_client.open().await;
    let listed = thread_client
        .call(1, "list_thread_pull_requests", json!({}))
        .await;
    let listed = &listed["result"]["structuredContent"]["pullRequests"];
    assert_eq!(
        listed.as_array().map(Vec::len),
        Some(2),
        "the caller's thread: {listed}"
    );
    let refused = thread_client
        .call(
            2,
            "link_pull_request",
            json!({ "url": "https://github.com/acme/demo/pull/1" }),
        )
        .await;
    assert_eq!(
        refused["result"]["content"][0]["text"],
        "The calling provider no longer owns an active thread run.",
        "{refused}"
    );
    // The device tools are listed for every thread, as upstream lists them, and run only for a
    // credential whose thread's settings let agents use devices. Devices are off here, so the
    // listing answers without starting anything.
    let off = "Device support is off. Ask the user to enable it in the Device panel before \
               installing or starting device tools.";
    let refused = thread_client.call(4, "device_list", json!({})).await;
    let refused = &refused["result"]["content"][0]["text"];
    assert!(refused.is_string() && refused != off, "{refused}");
    let (device_token, _) = own.turns.mcp.issue("t-full", "codex", false, true);
    let mut device_client = McpClient::new(own_port, &device_token);
    device_client.open().await;
    let reached = device_client.call(1, "device_list", json!({})).await;
    assert_eq!(reached["result"]["content"][0]["text"], off, "{reached}");
    own.turns.mcp.revoke_thread("t-a");
    let (status, _) = thread_client
        .post(&json!({ "jsonrpc": "2.0", "id": 3, "method": "ping" }), &[])
        .await;
    assert_eq!(status, 401);

    eprintln!("{} differences", differences.len());
    for difference in &differences {
        eprintln!("  {difference}");
    }
    drop(upstream);
    assert!(differences.is_empty(), "{} differences", differences.len());
}
