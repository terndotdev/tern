//! The Mac app tools and socket methods, tern's own, end to end on own mode: an MCP client
//! acting for a thread, another socket client, and a fake tern app that follows the request
//! stream, shares a made-up window and answers. Nothing here captures a screen or posts an
//! event; the fake app answers with a small PNG and with failures of its choosing.

use std::time::Duration;

use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use http_body_util::{BodyExt, Full};
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;

use crate::common::*;

const STREAM: u64 = 1;

/// An MCP session for one credential: `initialize`, then calls with its session id.
struct Mcp {
    port: u16,
    token: String,
    session: Option<String>,
    client: Client<hyper_util::client::legacy::connect::HttpConnector, Full<Bytes>>,
}

impl Mcp {
    async fn open(port: u16, token: &str) -> TestResult<Self> {
        let mut mcp = Self {
            port,
            token: token.to_owned(),
            session: None,
            client: Client::builder(TokioExecutor::new()).build_http(),
        };
        mcp.post(&json!({ "jsonrpc": "2.0", "id": 0, "method": "initialize", "params": { "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "mac-app-test", "version": "1" } } }))
            .await?;
        mcp.post(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }))
            .await?;
        Ok(mcp)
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
        let response = tokio::time::timeout(PATIENCE, self.client.request(request))
            .await
            .map_err(|_| "the Mac app fixture MCP response timed out")??;
        if let Some(session) = response.headers().get("mcp-session-id") {
            self.session = Some(session.to_str()?.to_owned());
        }
        let body = tokio::time::timeout(PATIENCE, response.into_body().collect())
            .await
            .map_err(|_| "the Mac app fixture MCP response body timed out")??
            .to_bytes();
        if body.is_empty() {
            return Ok(Value::Null);
        }
        Ok(serde_json::from_slice(&body)?)
    }

    async fn tools(&mut self) -> TestResult<Vec<String>> {
        let list = self
            .post(&json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }))
            .await?;
        list["result"]["tools"]
            .as_array()
            .ok_or("Mac app fixture MCP tool list has no tools array")?
            .iter()
            .map(|tool| {
                tool["name"]
                    .as_str()
                    .map(str::to_owned)
                    .ok_or_else(|| "Mac app fixture MCP tool had no name".into())
            })
            .collect()
    }

    async fn call(&mut self, name: &str, arguments: Value) -> TestResult<Value> {
        self.post(&json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": { "name": name, "arguments": arguments } }))
            .await
    }
}

fn port(address: &str) -> TestResult<u16> {
    let (endpoint, _) = address
        .split_once('#')
        .ok_or("Mac app fixture endpoint has no separator")?;
    url::Url::parse(endpoint)?
        .port()
        .ok_or("Mac app fixture endpoint has no port".into())
}

/// The text of a tool result, which says why a call failed.
fn says(result: &Value) -> String {
    result["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_default()
        .to_owned()
}

fn failed(result: &Value) -> bool {
    result["result"]["isError"] == true
}

/// The header of a PNG 1600 by 1200 pixels, in base64: all a tool reads of a picture.
const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAABkAAAASw";

/// The next request the fake app's stream sends, acknowledged.
async fn next_request(app: &mut Socket) -> TestResult<Value> {
    loop {
        let message = tokio::time::timeout(PATIENCE, app.next())
            .await
            .map_err(|_| "timed out waiting for a Mac app fixture socket request")?
            .ok_or("Mac app fixture socket closed before its next request")??;
        let Message::Text(text) = message else {
            continue;
        };
        let value: Value = serde_json::from_str(&text)?;
        for message in value.as_array().cloned().unwrap_or_else(|| vec![value]) {
            if message["_tag"] == "Chunk"
                && message["requestId"].as_str() == Some(STREAM.to_string().as_str())
            {
                let ack = json!({ "_tag": "Ack", "requestId": STREAM.to_string() });
                app.send(Message::text(ack.to_string())).await?;
                if let Some(item) = message["values"]
                    .as_array()
                    .and_then(|values| values.first())
                {
                    return Ok(item.clone());
                }
            }
        }
    }
}

fn window() -> Value {
    json!({
        "windowId": 77, "pid": 4242, "app": "Notes", "title": "Untitled",
        "width": 800.0, "height": 600.0, "screenRecording": true, "accessibility": true,
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn agents_reach_only_the_shared_window_and_only_while_allowed() -> TestResult {
    let base = tempfile::tempdir()?;
    let (own, address) = start_own(base.path()).await?;
    let port = port(&address)?;

    // A session opened while the setting was off lists no Mac app tools and cannot call them.
    let (plain, _) = own.turns.mcp.issue("t-plain", "codex", false, false, false);
    let mut plain = Mcp::open(port, &plain).await?;
    assert!(
        !plain
            .tools()
            .await?
            .iter()
            .any(|name| name.starts_with("mac_app_"))
    );
    let refused = plain.post(&json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": { "name": "mac_app_status", "arguments": {} } })).await?;
    assert!(
        refused["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("not found")),
        "{refused}"
    );

    let (token, _) = own.turns.mcp.issue("t-mac", "codex", false, false, true);
    let mut agent = Mcp::open(port, &token).await?;
    let tools = agent.tools().await?;
    for tool in [
        "mac_app_status",
        "mac_app_screenshot",
        "mac_app_click",
        "mac_app_drag",
        "mac_app_scroll",
        "mac_app_type_text",
        "mac_app_press_key",
    ] {
        assert!(tools.iter().any(|name| name == tool), "{tool} in {tools:?}");
    }

    // The setting is read on every call: off, nothing goes through.
    let off = agent.call("mac_app_screenshot", json!({})).await?;
    assert!(failed(&off) && says(&off).contains("turned off"), "{off}");

    let mut client = open(&address).await?;
    let exit = call(
        &mut client,
        1,
        "server.updateSettings",
        &json!({ "patch": { "enableAgentMacAppAccess": true } }),
    )
    .await?;
    assert_eq!(exit["_tag"], "Success", "{exit}");
    assert_eq!(exit["value"]["enableAgentMacAppAccess"], true);

    // On, but no tern app listens yet.
    let alone = agent.call("mac_app_screenshot", json!({})).await?;
    assert!(
        failed(&alone) && says(&alone).contains("not connected"),
        "{alone}"
    );

    // The fake app follows the stream; sharing before that is refused.
    let mut app = open(&address).await?;
    let early = call(&mut app, 2, "macApp.share", &json!({ "window": window() })).await?;
    assert_eq!(early["_tag"], "Failure", "{early}");
    start_stream(
        &mut app,
        STREAM,
        "macApp.subscribeAgentRequests",
        &json!({}),
    )
    .await?;
    assert_eq!(next_request(&mut app).await?, json!({ "type": "ready" }));
    let empty = agent.call("mac_app_screenshot", json!({})).await?;
    assert!(
        failed(&empty) && says(&empty).contains("No Mac app window"),
        "{empty}"
    );
    let shared = call(&mut app, 3, "macApp.share", &json!({ "window": window() })).await?;
    assert_eq!(shared["_tag"], "Success", "{shared}");

    let status = agent.call("mac_app_status", json!({})).await?;
    assert_eq!(
        status["result"]["structuredContent"]["window"]["windowId"],
        77
    );
    assert_eq!(status["result"]["structuredContent"]["connected"], true);

    // A screenshot goes to the app and comes back as an image.
    let shot = tokio::spawn(async move {
        let result = agent
            .call("mac_app_screenshot", json!({}))
            .await
            .map_err(|error| error.to_string())?;
        Ok::<_, String>((agent, result))
    });
    let request = next_request(&mut app).await?;
    assert_eq!(request["windowId"], 77);
    assert_eq!(request["action"], json!({ "action": "screenshot" }));
    let answered = call(
        &mut app,
        4,
        "macApp.respond",
        &json!({ "requestId": request["requestId"], "result": { "png": PNG, "window": { "width": 800.0, "height": 600.0 } } }),
    )
    .await?;
    assert_eq!(answered["_tag"], "Success", "{answered}");
    let (mut agent, shot) = shot.await??;
    assert!(!failed(&shot), "{shot}");
    assert_eq!(shot["result"]["content"][1]["type"], "image");
    assert_eq!(
        shot["result"]["structuredContent"]["screenshot"]["scale"],
        2.0
    );

    // Input needs a run under way of the calling thread, which this one has not.
    let idle = agent
        .call("mac_app_click", json!({ "x": 10, "y": 10 }))
        .await?;
    assert!(failed(&idle), "{idle}");
    // Arguments outside the tool's schema never reach the app.
    let bad = agent
        .call("mac_app_click", json!({ "x": 10, "y": 10, "clicks": 9 }))
        .await?;
    assert!(
        bad["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("Invalid parameters")),
        "{bad}"
    );

    // Another client drives it through the socket under the same rules: a point outside the
    // window is refused here, and a failure the app reports is a failure, never a success.
    let outside = call(
        &mut client,
        5,
        "macApp.control",
        &json!({ "action": "click", "x": 900, "y": 10 }),
    )
    .await?;
    assert_eq!(outside["_tag"], "Failure", "{outside}");
    let click = tokio::spawn(async move {
        let exit = call(
            &mut client,
            6,
            "macApp.control",
            &json!({ "action": "click", "x": 400, "y": 300, "clicks": 2 }),
        )
        .await
        .map_err(|error| error.to_string())?;
        Ok::<_, String>((client, exit))
    });
    let request = next_request(&mut app).await?;
    assert_eq!(
        request["action"],
        json!({ "action": "click", "x": 400.0, "y": 300.0, "button": "left", "clicks": 2, "modifiers": [] })
    );
    call(
        &mut app,
        7,
        "macApp.respond",
        &json!({ "requestId": request["requestId"], "result": { "done": true }, "error": "The window closed." }),
    )
    .await?;
    let (mut client, clicked) = click.await??;
    assert_eq!(clicked["_tag"], "Failure", "{clicked}");
    assert!(
        clicked.to_string().contains("The window closed."),
        "{clicked}"
    );

    // When the app goes away, so does the window it shared.
    drop(app);
    let gone = tokio::time::timeout(PATIENCE, async {
        loop {
            let status = call(&mut client, 8, "macApp.status", &json!({})).await?;
            if status["value"]["connected"] == false {
                return TestResult::Ok(status);
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .map_err(|_| "the app that went away stayed connected")??;
    assert_eq!(gone["value"]["window"], Value::Null);
    Ok(())
}
