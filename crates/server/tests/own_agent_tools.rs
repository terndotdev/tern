//! Own mode's MCP tool server (`/mcp`): the tool catalog it serves, checked against the one
//! recorded from upstream (`recorded_tool_catalog`).

mod common;

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use serde_json::{Value, json};

use common::*;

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
        .issue("recorded-catalog", "codex", false, true, false);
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
