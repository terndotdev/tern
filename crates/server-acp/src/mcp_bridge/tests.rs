//! The bridge against a fake MCP endpoint: the session the endpoint opens is sent back, the
//! endpoint's own requests reach the agent or are answered, and what fails is answered with
//! an error.

use std::convert::Infallible;
use std::sync::{Arc, Mutex};

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::service::service_fn;
use hyper::{Method, Request, Response};
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;
use tokio::net::TcpListener;

use super::{StdioBridge, call_tool, run_stdio_bridge};

/// What the endpoint was sent: the method, `mcp-session-id`, `mcp-protocol-version` and body.
type Seen = Arc<Mutex<Vec<(Method, Option<String>, Option<String>, Value)>>>;

/// An endpoint that opens session `sess-1` on `initialize`, asks a `ping` in the event stream
/// of `tools/call`, and fails `boom` with a 500.
async fn endpoint() -> (String, Seen) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}/mcp", listener.local_addr().unwrap());
    let seen: Seen = Arc::default();
    let record = seen.clone();
    tokio::spawn(async move {
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            let record = record.clone();
            tokio::spawn(async move {
                let service = service_fn(move |request: Request<Incoming>| {
                    let record = record.clone();
                    async move { Ok::<_, Infallible>(answer(request, &record).await) }
                });
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(TokioIo::new(stream), service)
                    .await;
            });
        }
    });
    (address, seen)
}

async fn answer(request: Request<Incoming>, seen: &Seen) -> Response<Full<Bytes>> {
    let header = |name: &str| {
        request
            .headers()
            .get(name)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned)
    };
    let (method, session, version) = (
        request.method().clone(),
        header("mcp-session-id"),
        header("mcp-protocol-version"),
    );
    let body = request.into_body().collect().await.unwrap().to_bytes();
    let message: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    seen.lock()
        .unwrap()
        .push((method, session, version, message.clone()));
    let json = |body: Value| {
        Response::builder()
            .header("content-type", "application/json")
            .header("mcp-session-id", "sess-1")
            .body(Full::new(Bytes::from(body.to_string())))
            .unwrap()
    };
    let empty = |status: u16| {
        Response::builder()
            .status(status)
            .body(Full::new(Bytes::new()))
            .unwrap()
    };
    match message["method"].as_str() {
        Some("initialize") => json(json!({
            "jsonrpc": "2.0", "id": message["id"], "result": { "protocolVersion": "2025-06-18" },
        })),
        Some("tools/call") => {
            let events = format!(
                "event: message\ndata: {}\n\nevent: message\ndata: {}\n\n",
                json!({ "jsonrpc": "2.0", "id": "srv-1", "method": "ping" }),
                json!({ "jsonrpc": "2.0", "id": message["id"], "result": { "content": [] } }),
            );
            Response::builder()
                .header("content-type", "text/event-stream; charset=utf-8")
                .body(Full::new(Bytes::from(events)))
                .unwrap()
        }
        Some("boom") => empty(500),
        _ => empty(202),
    }
}

#[tokio::test]
async fn the_stdio_bridge_relays_the_agents_lines_on_the_session_the_endpoint_opened() {
    let (address, seen) = endpoint().await;
    let (mut agent, input) = tokio::io::duplex(1 << 16);
    let (output, mut answers) = tokio::io::duplex(1 << 16);
    let bridge = tokio::spawn(run_stdio_bridge(
        StdioBridge {
            endpoint: address,
            authorization: "Bearer x".into(),
            tool_exposure: None,
        },
        input,
        output,
    ));
    let lines = [
        json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {} }).to_string(),
        json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }).to_string(),
        json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {} }).to_string(),
        json!({ "jsonrpc": "2.0", "id": 3, "method": "boom" }).to_string(),
        "not json".to_owned(),
    ];
    for line in lines {
        agent
            .write_all(format!("{line}\n").as_bytes())
            .await
            .unwrap();
    }
    drop(agent);
    bridge.await.unwrap().unwrap();
    let mut written = Vec::new();
    tokio::io::AsyncReadExt::read_to_end(&mut answers, &mut written)
        .await
        .unwrap();
    let written: Vec<Value> = String::from_utf8(written)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(written.len(), 5);
    assert!(written.contains(&json!({
        "jsonrpc": "2.0", "id": 1, "result": { "protocolVersion": "2025-06-18" },
    })));
    // The endpoint's own request reaches the agent, which answers it.
    assert!(written.contains(&json!({ "jsonrpc": "2.0", "id": "srv-1", "method": "ping" })));
    assert!(written.contains(&json!({ "jsonrpc": "2.0", "id": 2, "result": { "content": [] } })));
    assert!(written.contains(&json!({
        "jsonrpc": "2.0", "id": 3,
        "error": { "code": -32603, "message": "tern MCP endpoint responded with HTTP 500." },
    })));
    assert!(written.contains(&json!({
        "jsonrpc": "2.0", "id": null, "error": { "code": -32700, "message": "Parse error" },
    })));
    // Requests after the handshake go on the session it opened.
    let seen = seen.lock().unwrap();
    let call = seen
        .iter()
        .find(|(_, _, _, message)| message["method"] == "tools/call")
        .unwrap();
    assert_eq!(call.1.as_deref(), Some("sess-1"));
    assert_eq!(call.2.as_deref(), Some("2025-06-18"));
}

#[tokio::test]
async fn a_terminal_call_answers_the_endpoints_ping_and_ends_its_session() {
    let (address, seen) = endpoint().await;
    let result = call_tool(&address, "Bearer x", "orchestrator_capabilities", json!({}))
        .await
        .unwrap();
    assert_eq!(result, json!({ "content": [] }));
    let seen = seen.lock().unwrap();
    let methods: Vec<_> = seen
        .iter()
        .map(|(method, _, _, message)| {
            let name = message["method"].as_str().map(str::to_owned);
            (
                method.as_str().to_owned(),
                name.or_else(|| message["result"].as_object().map(|_| "reply".into())),
            )
        })
        .collect();
    assert_eq!(
        methods,
        [
            ("POST".to_owned(), Some("initialize".to_owned())),
            (
                "POST".to_owned(),
                Some("notifications/initialized".to_owned())
            ),
            ("POST".to_owned(), Some("tools/call".to_owned())),
            ("POST".to_owned(), Some("reply".to_owned())),
            ("DELETE".to_owned(), None),
        ]
    );
    assert_eq!(seen[4].1.as_deref(), Some("sess-1"));
}
