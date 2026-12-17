//! Delegated tasks on own mode's `/mcp` (`orchestrator_capabilities`, `delegate_task`,
//! `task_status` and `task_cancel`).
//!
//! `the_tools_act_only_for_a_running_thread` checks what tern decides before a delegation is
//! written. An outside MCP client neither sees nor calls the task tools, and a thread's agent is
//! refused a task in another project or environment, an unknown task, and any task while its
//! thread runs nothing.

use std::time::Duration;

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use rusqlite::Connection;
use serde_json::{Value, json};
use tern_server::own::access::{Client as AuthClient, Issue, SESSION_TTL_MS, STANDARD_SCOPES};

use crate::common::*;

const MCP_TIMEOUT: Duration = Duration::from_secs(15);

const DISPATCH: &str = "orchestration.dispatchCommand";

/// An MCP session on one server.
struct McpClient {
    port: u16,
    token: String,
    session: Option<String>,
    client: Client<hyper_util::client::legacy::connect::HttpConnector, Full<Bytes>>,
}

impl McpClient {
    async fn open(port: u16, token: &str) -> TestResult<Self> {
        let mut client = Self {
            port,
            token: token.to_owned(),
            session: None,
            client: Client::builder(TokioExecutor::new()).build_http(),
        };
        client
            .post(&json!({ "jsonrpc": "2.0", "id": 0, "method": "initialize", "params": { "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "harness", "version": "1" } } }))
            .await?;
        client
            .post(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }))
            .await?;
        Ok(client)
    }

    async fn post(&mut self, message: &Value) -> TestResult<Value> {
        let mut request = hyper::Request::post(format!("http://127.0.0.1:{}/mcp", self.port))
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream")
            .header("authorization", format!("Bearer {}", self.token));
        if let Some(session) = &self.session {
            request = request
                .header("mcp-session-id", session)
                .header("mcp-protocol-version", "2025-06-18");
        }
        let request = request.body(Full::new(Bytes::from(message.to_string())))?;
        let method = &message["method"];
        tokio::time::timeout(MCP_TIMEOUT, async {
            let response = self.client.request(request).await?;
            if let Some(session) = response.headers().get("mcp-session-id") {
                self.session = Some(session.to_str()?.to_owned());
            }
            let body = response.into_body().collect().await?.to_bytes();
            if body.is_empty() && method == "notifications/initialized" {
                return Ok(Value::Null);
            }
            Ok(serde_json::from_slice(&body)?)
        })
        .await
        .map_err(|_| format!("MCP request {method} timed out"))?
    }

    async fn names(&mut self) -> TestResult<Vec<String>> {
        let listed = self
            .post(&json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }))
            .await?;
        listed["result"]["tools"]
            .as_array()
            .ok_or_else(|| format!("MCP response has no tool list: {listed}"))?
            .iter()
            .map(|tool| {
                tool["name"]
                    .as_str()
                    .map(str::to_owned)
                    .ok_or_else(|| format!("MCP tool has no name: {tool}").into())
            })
            .collect()
    }

    /// The failure code a tool answered with, or the JSON-RPC error's message.
    async fn refusal(&mut self, name: &str, arguments: Value) -> TestResult<String> {
        let answer = self
            .post(&json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": { "name": name, "arguments": arguments } }))
            .await?;
        if let Some(message) = answer["error"]["message"].as_str() {
            return Ok(message.to_owned());
        }
        assert_eq!(answer["result"]["isError"], true, "{answer}");
        let text = answer["result"]["content"][0]["text"]
            .as_str()
            .ok_or_else(|| format!("MCP refusal has no text: {answer}"))?;
        serde_json::from_str::<Value>(text)?["code"]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| format!("MCP refusal has no code: {text}").into())
    }
}

fn port(address: &str) -> TestResult<u16> {
    address
        .parse::<hyper::Uri>()?
        .port_u16()
        .ok_or_else(|| format!("server address has no port: {address}").into())
}

#[tokio::test]
async fn the_tools_act_only_for_a_running_thread() -> TestResult {
    let base = tempfile::tempdir()?;
    let root = base.path().join("demo");
    std::fs::create_dir_all(&root)?;
    let (own, address) = start_own(base.path()).await?;
    let mut socket = open(&address).await?;
    let project = json!({ "type": "project.create", "commandId": "s-p", "projectId": "p-demo", "title": "Demo", "workspaceRoot": root });
    assert_eq!(
        call(&mut socket, 1, "projects.mutate", &project).await?["_tag"],
        "Success"
    );
    let thread = json!({ "type": "thread.create", "commandId": "s-t", "threadId": "t-demo", "projectId": "p-demo", "title": "Demo", "createdBy": "user", "creationSource": "web", "modelSelection": { "instanceId": "codex", "model": "gpt-5.5" }, "runtimeMode": "auto", "interactionMode": "default", "branch": null, "worktreePath": null });
    assert_eq!(
        call(&mut socket, 2, DISPATCH, &thread).await?["_tag"],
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
        .map_err(|error| format!("could not issue an outside MCP token: {error:?}"))?;
    let port = port(&address)?;
    let mut outside = McpClient::open(port, &issued.token).await?;
    let names = outside.names().await?;
    assert!(names.contains(&"orchestrator_capabilities".to_owned()));
    for hidden in ["delegate_task", "task_status", "task_cancel"] {
        assert!(!names.contains(&hidden.to_owned()), "{names:?}");
    }
    assert_eq!(
        outside
            .refusal("delegate_task", json!({ "task": "Survey" }))
            .await?,
        "Tool 'delegate_task' not found"
    );

    let (token, _) = own.turns.mcp.issue("t-demo", "codex", false, false, false);
    let mut agent = McpClient::open(port, &token).await?;
    let names = agent.names().await?;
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
            agent.refusal("delegate_task", arguments.clone()).await?,
            code,
            "{arguments}"
        );
    }
    for tool in ["task_status", "task_cancel"] {
        assert_eq!(
            agent
                .refusal(tool, json!({ "taskId": "node:none" }))
                .await?,
            "task_not_found"
        );
    }
    let capabilities = agent
        .post(&json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": { "name": "orchestrator_capabilities", "arguments": {} } }))
        .await?;
    let capabilities = &capabilities["result"]["structuredContent"];
    assert_eq!(capabilities["parentThreadId"], "t-demo");
    assert_eq!(capabilities["runtimeMode"], "auto");
    // Nothing was written for the refused delegations.
    let tasks: i64 = Connection::open(own.db.path())?.query_row(
        "SELECT COUNT(*) FROM orchestration_v2_projection_subagents",
        [],
        |row| row.get(0),
    )?;
    assert_eq!(tasks, 0);
    Ok(())
}
