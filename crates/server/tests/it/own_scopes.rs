//! Own mode refuses an RPC whose session lacks the scope the method, or its payload, needs, as
//! upstream refused the same calls in `tests/fixtures/scopes.json` (recorded with
//! `tests/fixtures/record-scopes.ts`).

use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{Value, json};
use tern_protocol::server::{GET_SETTINGS, ServerSettings, UPDATE_SETTINGS};
use tern_protocol::usage::GET_SUMMARY;
use tern_server::own::access::{Client, Issue, SESSION_TTL_MS};
use tern_server::own::{self, Own};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

const FIXTURE: &str = include_str!("../fixtures/scopes.json");

#[derive(Deserialize)]
struct Fixture {
    cases: Vec<Case>,
}

#[derive(Deserialize)]
struct Case {
    name: String,
    scopes: Vec<String>,
    tag: String,
    payload: Value,
    exit: Value,
}

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

async fn open(own: &Arc<Own>, port: u16, scopes: &[String]) -> Socket {
    let issued = own
        .access
        .issue(
            &Issue {
                subject: "cli-issued-session",
                scopes,
                method: "bearer-access-token",
                ttl_ms: SESSION_TTL_MS,
                renewal_window_ms: None,
                proof_key: None,
                client: &Client::default(),
            },
            jiff::Timestamp::now().as_millisecond(),
        )
        .unwrap();
    let mut request = format!("ws://127.0.0.1:{port}/ws")
        .into_client_request()
        .unwrap();
    request.headers_mut().insert(
        "authorization",
        format!("Bearer {}", issued.token).parse().unwrap(),
    );
    tokio_tungstenite::connect_async(request).await.unwrap().0
}

/// Sends one request and returns its exit, acknowledging chunks on the way.
async fn call(socket: &mut Socket, id: u64, tag: &str, payload: &Value) -> Value {
    call_raw(socket, id, tag, &payload.to_string()).await
}

async fn call_raw(socket: &mut Socket, id: u64, tag: &str, payload: &str) -> Value {
    let tag = json!(tag);
    let request =
        format!(r#"{{"_tag":"Request","id":"{id}","tag":{tag},"payload":{payload},"headers":[]}}"#);
    socket.send(Message::text(request)).await.unwrap();
    let key = id.to_string();
    loop {
        let message = tokio::time::timeout(Duration::from_secs(10), socket.next())
            .await
            .expect("an answer in time")
            .unwrap()
            .unwrap();
        let Message::Text(text) = message else {
            continue;
        };
        let message: Value = serde_json::from_str(&text).unwrap();
        for message in message.as_array().cloned().unwrap_or_else(|| vec![message]) {
            if message["_tag"] == "Exit" && message["requestId"] == key.as_str() {
                return message["exit"].clone();
            }
        }
    }
}

#[tokio::test]
async fn custom_prices_require_the_settings_scopes() {
    let dir = tempfile::tempdir().unwrap();
    let own = Own::open(dir.path(), dir.path()).unwrap();
    own.settings
        .update(&json!({ "patch": { "mcpServers": { "fixture": {
            "transport": { "type": "http", "url": "https://mcp.example.invalid/", "headers": [
                { "name": "Authorization", "value": "fake-bearer", "sensitive": true }
            ]}
        }}}}))
        .await
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(own::serve(listener, own.clone()));
    let mut reader = open(&own, port, &["orchestration:read".into()]).await;
    let mut writer = open(&own, port, &["settings:write".into()]).await;
    let patch = json!({ "patch": {
        "usagePriceOverrides": { "example": {
            "inputCostPerMillionTokens": 1, "outputCostPerMillionTokens": 2
        }},
        "usageModelAliases": {"preview": "example"},
    }});

    async fn denied(socket: &mut Socket, method: &str, input: &Value, permission: &str) {
        let failure = call(socket, 1, method, input).await;
        assert_eq!(failure["_tag"], "Failure", "{failure}");
        assert_eq!(
            failure["cause"][0]["error"]["requiredPermission"], permission,
            "{failure}"
        );
    }
    denied(&mut reader, UPDATE_SETTINGS, &patch, "settings:write").await;
    denied(&mut writer, GET_SETTINGS, &json!({}), "orchestration:read").await;
    denied(&mut reader, GET_SUMMARY, &json!({}), "diagnostics:read").await;

    let old = call(&mut reader, 2, GET_SETTINGS, &json!({})).await;
    assert_eq!(old["value"]["usagePriceOverrides"], json!({}));
    let updated = call(&mut writer, 2, UPDATE_SETTINGS, &patch).await;
    assert_eq!(updated["_tag"], "Success", "{updated}");
    let duplicate = call_raw(
        &mut writer,
        3,
        UPDATE_SETTINGS,
        r#"{"patch":{"usageModelAliases":{"preview":"wrong","preview":null}}}"#,
    )
    .await;
    assert_eq!(duplicate["_tag"], "Failure", "{duplicate}");
    assert_eq!(
        duplicate["cause"][0]["error"]["_tag"], "ServerSettingsError",
        "{duplicate}"
    );

    let read = call(&mut reader, 3, GET_SETTINGS, &json!({})).await;
    assert_eq!(read["value"], updated["value"]);
    assert!(!read.to_string().contains("fake-bearer"));
    assert_eq!(
        read["value"]["mcpServers"]["fixture"]["transport"]["headers"][0]["valueRedacted"],
        true
    );
    let parsed: ServerSettings = serde_json::from_value(read["value"].clone()).unwrap();
    assert_eq!(parsed.usage_prices.usage_price_overrides.len(), 1);
    assert_eq!(
        parsed.usage_prices.usage_model_aliases["preview"],
        "example"
    );
}

#[tokio::test]
async fn refuses_what_upstream_refuses() {
    let fixture: Fixture = serde_json::from_str(FIXTURE).unwrap();
    assert!(!fixture.cases.is_empty(), "scopes.json holds no cases");
    let dir = tempfile::tempdir().unwrap();
    let own = Own::open(dir.path(), dir.path()).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(own::serve(listener, own.clone()));
    for (id, case) in (1..).zip(&fixture.cases) {
        let mut socket = open(&own, port, &case.scopes).await;
        assert_eq!(case.exit["_tag"], "Failure", "{}", case.name);
        let exit = call(&mut socket, id, &case.tag, &case.payload).await;
        assert_eq!(exit, case.exit, "{}", case.name);
    }
    // With the scope, the same call reaches the method.
    let mut socket = open(&own, port, &["orchestration:read".to_owned()]).await;
    let exit = call(&mut socket, 99, "server.probe", &json!({})).await;
    assert_eq!(exit["_tag"], "Success");
}
