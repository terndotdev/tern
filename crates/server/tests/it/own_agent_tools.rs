//! Own mode's MCP tool server (`/mcp`): the tool catalog it serves, checked against the one
//! recorded from upstream (`recorded_tool_catalog`).

mod background_wait;
mod batch_creation;
mod coordination;
mod delegated_progress;
mod delegated_wait;
mod interrupt;
#[cfg(unix)]
mod issues;
mod metadata;
mod new_thread_defaults;
mod panel;
mod preview;
mod queue_order;
mod queued_wake;
mod remembered_options;
mod scheduled;
mod scratch;
mod stale_queue;
mod steering;
mod wait_hint;
mod workflow_steps;
mod workflows;

use std::time::Duration;

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use serde_json::{Value, json};
use tern_server::own::{
    Own,
    access::{Client as AuthClient, Issue, SESSION_TTL_MS},
};

use crate::common::*;

type McpResult<T> = std::io::Result<T>;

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
    async fn post(&mut self, message: &Value, headers: &[(&str, &str)]) -> McpResult<(u16, Value)> {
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
            .map_err(std::io::Error::other)?;
        let response = tokio::time::timeout(Duration::from_secs(15), self.client.request(request))
            .await
            .map_err(|_| {
                std::io::Error::other(format!("MCP {} request timed out", message["method"]))
            })?
            .map_err(std::io::Error::other)?;
        let status = response.status().as_u16();
        if let Some(session) = response.headers().get("mcp-session-id") {
            self.session = Some(session.to_str().map_err(std::io::Error::other)?.to_owned());
        }
        let body = tokio::time::timeout(Duration::from_secs(15), response.into_body().collect())
            .await
            .map_err(|_| {
                std::io::Error::other(format!("MCP {} response body timed out", message["method"]))
            })?
            .map_err(std::io::Error::other)?
            .to_bytes();
        let body = if body.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&body).unwrap_or_else(|_| json!(String::from_utf8_lossy(&body)))
        };
        Ok((status, body))
    }

    async fn open(&mut self) -> McpResult<Value> {
        let (_, initialized) = self
            .post(
                &json!({ "jsonrpc": "2.0", "id": 0, "method": "initialize", "params": { "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "harness", "version": "1" } } }),
                &[],
            )
            .await?;
        let (status, _) = self
            .post(
                &json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
                &[],
            )
            .await?;
        assert_eq!(status, 202, "port {}: {initialized}", self.port);
        Ok(initialized)
    }

    async fn invoke(
        &mut self,
        name: &str,
        arguments: Value,
        headers: &[(&str, &str)],
    ) -> McpResult<Value> {
        let (status, response) = self
            .post(
                &json!({
                    "jsonrpc": "2.0", "id": 2, "method": "tools/call",
                    "params": {"name": name, "arguments": arguments},
                }),
                headers,
            )
            .await?;
        assert_eq!(status, 200, "{response}");
        Ok(response)
    }
}

fn port(address: &str) -> TestResult<u16> {
    address
        .parse::<hyper::Uri>()?
        .port_u16()
        .ok_or_else(|| format!("server address has no port: {address}").into())
}

fn read_only_client(own: &Own, port: u16) -> TestResult<McpClient> {
    client_with_scope(own, port, "orchestration:read")
}

fn client_with_scope(own: &Own, port: u16, scope: &str) -> TestResult<McpClient> {
    let issued = own
        .access
        .issue(
            &Issue {
                subject: tern_server::auth::MCP_CLIENT_SUBJECT,
                scopes: &[scope.to_owned()],
                method: "bearer-access-token",
                ttl_ms: SESSION_TTL_MS,
                renewal_window_ms: None,
                proof_key: None,
                client: &AuthClient::default(),
            },
            jiff::Timestamp::now().as_millisecond(),
        )
        .map_err(|error| format!("could not issue MCP token for {scope}: {error:?}"))?;
    Ok(McpClient::new(port, &issued.token))
}

fn success(response: &Value) -> &Value {
    assert_eq!(response["result"]["isError"], false, "{response}");
    &response["result"]["structuredContent"]
}

fn refusal(response: &Value) -> TestResult<Value> {
    assert_eq!(response["result"]["isError"], true, "{response}");
    let text = response["result"]["content"][0]["text"]
        .as_str()
        .ok_or_else(|| format!("MCP refusal has no text: {response}"))?;
    Ok(serde_json::from_str(text)?)
}

pub async fn project(
    socket: &mut Socket,
    root: &std::path::Path,
    id: &str,
    title: &str,
) -> TestResult {
    let root = root.join(id);
    std::fs::create_dir(&root)?;
    let result = call(
        socket,
        1,
        "projects.mutate",
        &json!({
            "type": "project.create", "commandId": format!("create-{id}"),
            "projectId": id, "title": title, "workspaceRoot": root,
        }),
    )
    .await?;
    assert_eq!(result["_tag"], "Success", "{result}");
    Ok(())
}

pub async fn dispatch(socket: &mut Socket, command: Value) -> TestResult {
    let result = call(socket, 2, "orchestration.dispatchCommand", &command).await?;
    assert_eq!(result["_tag"], "Success", "{command}: {result}");
    Ok(())
}

async fn wait_for_shell(
    own: &Own,
    mut changes: tokio::sync::watch::Receiver<u64>,
    id: &str,
    check: impl Fn(&Value) -> bool,
) -> TestResult<Value> {
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let shell = own
                .shell
                .thread_shell(id)
                .map_err(|error| format!("read synthetic thread {id}'s shell: {error}"))?;
            if check(&shell) {
                return Ok(shell);
            }
            changes
                .changed()
                .await
                .map_err(|_| format!("database changes ended while waiting for thread {id}"))?;
        }
    })
    .await
    .map_err(|_| format!("thread {id}'s shell did not reach the expected state"))?
}

pub fn thread(id: &str, project: &str, title: &str) -> Value {
    let mut thread = replay::create_thread(id, "default");
    thread["projectId"] = json!(project);
    thread["title"] = json!(title);
    thread["titleRenamed"] = json!(true);
    thread["modelSelection"] = fake_provider::selection();
    thread["runtimeMode"] = json!("approval-required");
    thread
}

/// Replays the pinned upstream tool catalog without Node, the bridge or a provider process.
#[tokio::test]
async fn recorded_tool_catalog() -> TestResult {
    let base = tempfile::tempdir().unwrap();
    let (own, address) = start_own_with(base.path(), scratch_tools(base.path())).await?;
    let _socket = open(&address).await?;
    let port = port(&address)?;
    let prepared = own
        .turns
        .mcp
        .prepare(&tern_server_mcp::Prepare {
            thread_id: "recorded-catalog",
            provider_instance_id: "claudeAgent",
            subagent: false,
            background_wait: true,
            device: true,
            mac_app: false,
        })
        .unwrap();
    let token = prepared
        .authorization_header
        .strip_prefix("Bearer ")
        .unwrap();
    let mut client = McpClient::new(port, token);
    client.open().await?;
    let list = json!({ "jsonrpc": "2.0", "id": 5, "method": "tools/list" });
    let recorded = [
        include_str!("../../../server-agent-tools/fixtures/tools-list.json"),
        include_str!("../../../server-agent-tools/fixtures/panel-tools.json"),
        include_str!("../../../server-agent-tools/fixtures/preview-tools.json"),
    ]
    .map(|tools| serde_json::from_str::<Vec<Value>>(tools).unwrap())
    .concat();
    for (header, deferred) in [
        (vec![], false),
        (vec![("tern-tool-exposure", "deferred-proxy")], true),
    ] {
        let expected = recorded
            .iter()
            .filter(|tool| {
                let name = tool["name"].as_str().unwrap();
                matches!(name, "tool_call" | "tool_search") == deferred
            })
            .collect::<Vec<_>>();
        let (status, reply) = client.post(&list, &header).await?;
        assert_eq!(status, 200, "{reply}");
        assert!(same_text(&reply["result"]["tools"], &json!(expected)));
    }
    own.turns.mcp.revoke_thread("recorded-catalog");
    assert_eq!(client.post(&list, &[]).await?.0, 401);
    Ok(())
}

#[tokio::test]
async fn thread_search_defaults_to_the_callers_project_and_includes_messages() -> TestResult {
    let base = tempfile::tempdir().unwrap();
    let (own, address) = start_own_with(base.path(), scratch_tools(base.path())).await?;
    fake_provider::attach(&own);
    let mut socket = open(&address).await?;
    project(&mut socket, base.path(), "p-main", "Main project").await?;
    project(&mut socket, base.path(), "p-other", "Other project").await?;
    dispatch(&mut socket, thread("title", "p-main", "Jade release")).await?;
    dispatch(&mut socket, thread("message", "p-main", "Status report")).await?;
    let mut other = thread("other", "p-other", "Jade release elsewhere");
    other["branch"] = json!("feat/jade-rollout");
    dispatch(&mut socket, other).await?;
    dispatch(
        &mut socket,
        thread("archived", "p-main", "Jade release archive"),
    )
    .await?;
    dispatch(
        &mut socket,
        json!({
            "type": "thread.archive", "commandId": "archive-thread", "threadId": "archived",
        }),
    )
    .await?;
    let mut message = replay::message("message", 1);
    message["text"] = json!("The jade release passed the checks.");
    dispatch(&mut socket, message).await?;
    let (token, _) = own.turns.mcp.issue("title", "codex", false, false, false);
    let mut agent = McpClient::new(port(&address)?, &token);
    agent.open().await?;
    let response = agent
        .invoke(
            "tern_thread_search",
            json!({"query": " jade release "}),
            &[],
        )
        .await?;
    let result = success(&response);
    assert_eq!(result["currentThreadId"], "title");
    let matches = result["matches"].as_array().unwrap();
    assert_eq!(matches.len(), 2, "{matches:?}");
    assert_eq!(matches[0]["threadId"], "title");
    assert_eq!(matches[0]["source"], "title");
    assert_eq!(matches[1]["threadId"], "message");
    assert_eq!(matches[1]["source"], "user");
    assert!(
        matches[1]["snippet"]
            .as_str()
            .unwrap()
            .contains("jade release")
    );
    assert!(
        matches[1]["link"]
            .as_str()
            .unwrap()
            .contains("tern-thread:")
    );

    let mut outside = read_only_client(&own, port(&address)?)?;
    outside.open().await?;
    let response = outside
        .invoke("tern_thread_search", json!({"query": "jade release"}), &[])
        .await?;
    let result = success(&response);
    assert!(result["currentThreadId"].is_null());
    assert_eq!(result["matches"].as_array().unwrap().len(), 3);
    let proxy = [("tern-tool-exposure", "deferred-proxy")];
    let found = agent
        .invoke(
            "tool_search",
            json!({"query": "tern_thread_search"}),
            &proxy,
        )
        .await?;
    assert_eq!(success(&found)["tools"][0]["name"], "tern_thread_search");
    let response = agent
        .invoke(
            "tool_call",
            json!({
                "name": "tern_thread_search",
                "arguments": {"query": "jade-rollout", "projectId": "p-other", "limit": 1},
            }),
            &proxy,
        )
        .await?;
    assert_eq!(success(&response)["matches"][0]["threadId"], "other");
    Ok(())
}

#[tokio::test]
async fn thread_configuration_checks_write_access_live_runs_and_mode_ceilings() -> TestResult {
    let base = tempfile::tempdir().unwrap();
    let (own, address) = start_own_with(base.path(), scratch_tools(base.path())).await?;
    fake_provider::attach_paused(&own);
    let mut socket = open(&address).await?;
    project(&mut socket, base.path(), "p-main", "Fixture").await?;
    for id in ["agent", "target", "broad", "default"] {
        let mut create = thread(id, "p-main", id);
        if id != "default" {
            create["interactionMode"] = json!("plan");
        }
        if id == "broad" {
            create["runtimeMode"] = json!("full-access");
        }
        dispatch(&mut socket, create).await?;
    }

    let tool = "tern_thread_configure";
    let selection = json!({ "instanceId": "codex", "model": "gpt-5.5" });
    let change = |thread_id| json!({ "threadId": thread_id, "modelSelection": selection });
    let mut outside = read_only_client(&own, port(&address)?)?;
    outside.open().await?;
    let read = outside
        .invoke(tool, json!({"threadId": "target"}), &[])
        .await?;
    assert_eq!(success(&read)["modelSelection"], fake_provider::selection());
    assert_eq!(success(&read)["interactionMode"], "plan");
    let denied = refusal(&outside.invoke(tool, change("target"), &[]).await?)?;
    assert_eq!(denied["message"], "This MCP client has read-only access.");

    let (token, _) = own.turns.mcp.issue("agent", "codex", false, false, false);
    let mut agent = McpClient::new(port(&address)?, &token);
    agent.open().await?;
    let denied = refusal(&agent.invoke(tool, change("target"), &[]).await?)?;
    assert_eq!(denied["code"], "parent_not_active");

    let mut changes = own.db.changes();
    dispatch(&mut socket, replay::message("agent", 1)).await?;
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let shell = own.shell.thread_shell("agent").unwrap();
            if shell["activityRunStatus"] == "running" {
                break;
            }
            changes.changed().await.unwrap();
        }
    })
    .await
    .expect("the fake provider starts a run");
    let (token, _) = own.turns.mcp.issue("agent", "codex", false, false, false);
    let mut agent = McpClient::new(port(&address)?, &token);
    agent.open().await?;
    let denied = refusal(&agent.invoke(tool, change("broad"), &[]).await?)?;
    assert_eq!(denied["code"], "runtime_mode_escalation_denied");
    let denied = refusal(&agent.invoke(tool, change("default"), &[]).await?)?;
    assert_eq!(denied["code"], "interaction_mode_escalation_denied");
    let denied = refusal(&agent.invoke(tool, json!({"threadId": "target", "modelSelection": {
        "instanceId": "codex", "model": "gpt-5.5", "options": {"_t3/session-mode": "unrestricted"},
    }}), &[]).await?)?;
    assert_eq!(denied["code"], "runtime_mode_escalation_denied");

    let response = agent.invoke(tool, change("target"), &[]).await?;
    assert!(success(&response)["sequence"].is_u64());
    let read = outside
        .invoke(tool, json!({"threadId": "target"}), &[])
        .await?;
    assert_eq!(success(&read)["modelSelection"], selection);
    assert_eq!(success(&read)["runtimeMode"], "approval-required");
    assert_eq!(success(&read)["interactionMode"], "plan");
    Ok(())
}
