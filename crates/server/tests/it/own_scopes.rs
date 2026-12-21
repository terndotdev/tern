//! Own mode refuses an RPC whose session lacks the scope the method, or its payload, needs, as
//! upstream refused the same calls in `tests/fixtures/scopes.json` (recorded with
//! `tests/fixtures/record-scopes.ts`).

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{Value, json};
use tern_protocol::server::{GET_SETTINGS, ServerSettings, UPDATE_SETTINGS};
use tern_protocol::usage::GET_SUMMARY;
use tern_server::own::access::{Client, Issue, SESSION_TTL_MS};
use tokio_tungstenite::tungstenite::Message;

use crate::common::{Socket, TestResult, connect, serve_on_loopback};
use tern_server::own::Own;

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

async fn open(own: &Own, port: u16, scopes: &[String]) -> TestResult<Socket> {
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
        .map_err(|error| format!("issue test scope session: {error:?}"))?;
    connect(&format!("ws://127.0.0.1:{port}/ws"), &issued.token).await
}

/// Sends one request and returns its exit, skipping unrelated frames.
async fn call(socket: &mut Socket, id: u64, tag: &str, payload: &Value) -> TestResult<Value> {
    call_raw(socket, id, tag, &payload.to_string()).await
}

async fn call_raw(socket: &mut Socket, id: u64, tag: &str, payload: &str) -> TestResult<Value> {
    let tag = json!(tag);
    let request =
        format!(r#"{{"_tag":"Request","id":"{id}","tag":{tag},"payload":{payload},"headers":[]}}"#);
    socket.send(Message::text(request)).await?;
    let key = id.to_string();
    loop {
        let message = tokio::time::timeout(Duration::from_secs(10), socket.next())
            .await
            .map_err(|_| format!("scope test request {id} timed out"))?
            .ok_or_else(|| format!("scope test socket closed before request {id} exited"))??;
        let Message::Text(text) = message else {
            continue;
        };
        let message: Value = serde_json::from_str(&text)?;
        for message in message.as_array().cloned().unwrap_or_else(|| vec![message]) {
            if message["_tag"] == "Exit" && message["requestId"] == key.as_str() {
                return Ok(message["exit"].clone());
            }
        }
    }
}

#[tokio::test]
async fn custom_prices_require_the_settings_scopes() -> TestResult {
    let dir = tempfile::tempdir()?;
    let own = Own::open(dir.path(), dir.path())?;
    own.settings
        .update(&json!({ "patch": { "mcpServers": { "fixture": {
            "transport": { "type": "http", "url": "https://mcp.example.invalid/", "headers": [
                { "name": "Authorization", "value": "fake-bearer", "sensitive": true }
            ]}
        }}}}))
        .await
        .map_err(|error| format!("seed test settings: {error}"))?;
    let port = serve_on_loopback(own.clone()).await?.port();
    let mut reader = open(&own, port, &["orchestration:read".into()]).await?;
    let mut writer = open(&own, port, &["settings:write".into()]).await?;
    let patch = json!({ "patch": {
        "usagePriceOverrides": { "example": {
            "inputCostPerMillionTokens": 1, "outputCostPerMillionTokens": 2
        }},
        "usageModelAliases": {"preview": "example"},
    }});

    async fn denied(
        socket: &mut Socket,
        method: &str,
        input: &Value,
        permission: &str,
    ) -> TestResult {
        let failure = call(socket, 1, method, input).await?;
        assert_eq!(failure["_tag"], "Failure", "{failure}");
        assert_eq!(
            failure["cause"][0]["error"]["requiredPermission"], permission,
            "{failure}"
        );
        Ok(())
    }
    denied(&mut reader, UPDATE_SETTINGS, &patch, "settings:write").await?;
    denied(&mut writer, GET_SETTINGS, &json!({}), "orchestration:read").await?;
    denied(&mut reader, GET_SUMMARY, &json!({}), "diagnostics:read").await?;

    let old = call(&mut reader, 2, GET_SETTINGS, &json!({})).await?;
    assert_eq!(old["value"]["usagePriceOverrides"], json!({}));
    let updated = call(&mut writer, 2, UPDATE_SETTINGS, &patch).await?;
    assert_eq!(updated["_tag"], "Success", "{updated}");
    let duplicate = call_raw(
        &mut writer,
        3,
        UPDATE_SETTINGS,
        r#"{"patch":{"usageModelAliases":{"preview":"wrong","preview":null}}}"#,
    )
    .await?;
    assert_eq!(duplicate["_tag"], "Failure", "{duplicate}");
    assert_eq!(
        duplicate["cause"][0]["error"]["_tag"], "ServerSettingsError",
        "{duplicate}"
    );

    let read = call(&mut reader, 3, GET_SETTINGS, &json!({})).await?;
    assert_eq!(read["value"], updated["value"]);
    assert!(!read.to_string().contains("fake-bearer"));
    assert_eq!(
        read["value"]["mcpServers"]["fixture"]["transport"]["headers"][0]["valueRedacted"],
        true
    );
    let parsed: ServerSettings = serde_json::from_value(read["value"].clone())?;
    assert_eq!(parsed.usage_prices.usage_price_overrides.len(), 1);
    assert_eq!(
        parsed.usage_prices.usage_model_aliases["preview"],
        "example"
    );
    Ok(())
}

#[tokio::test]
async fn hooks_need_the_scopes_of_mcp_servers_and_project_scripts() -> TestResult {
    let dir = tempfile::tempdir()?;
    let own = Own::open(dir.path(), dir.path())?;
    let port = serve_on_loopback(own.clone()).await?.port();
    let patch = json!({ "patch": { "customHooks": { "log": {
        "event": "beforeTool", "command": "true", "timeout": 30
    }}}});
    for (id, (scopes, missing)) in (1..).zip([
        (&["settings:write"][..], "providers:manage"),
        (&["providers:manage"][..], "orchestration:operate"),
        (&["orchestration:operate"][..], "providers:manage"),
    ]) {
        let scopes: Vec<String> = scopes.iter().map(|&scope| scope.to_owned()).collect();
        let mut socket = open(&own, port, &scopes).await?;
        let failure = call(&mut socket, id, UPDATE_SETTINGS, &patch).await?;
        assert_eq!(failure["_tag"], "Failure", "{failure}");
        assert_eq!(
            failure["cause"][0]["error"]["requiredPermission"], missing,
            "{failure}"
        );
    }
    assert_eq!(own.settings.current()["customHooks"], json!({}));
    let scopes = [
        "providers:manage".to_owned(),
        "orchestration:operate".to_owned(),
    ];
    let mut socket = open(&own, port, &scopes).await?;
    let updated = call(&mut socket, 9, UPDATE_SETTINGS, &patch).await?;
    assert_eq!(updated["_tag"], "Success", "{updated}");
    assert_eq!(updated["value"]["customHooks"]["log"]["command"], "true");
    Ok(())
}

#[tokio::test]
async fn refuses_what_upstream_refuses() -> TestResult {
    let fixture: Fixture = serde_json::from_str(FIXTURE)?;
    assert!(!fixture.cases.is_empty(), "scopes.json holds no cases");
    let dir = tempfile::tempdir()?;
    let own = Own::open(dir.path(), dir.path())?;
    let port = serve_on_loopback(own.clone()).await?.port();
    for (id, case) in (1..).zip(&fixture.cases) {
        let mut socket = open(&own, port, &case.scopes).await?;
        assert_eq!(case.exit["_tag"], "Failure", "{}", case.name);
        let exit = call(&mut socket, id, &case.tag, &case.payload).await?;
        assert_eq!(exit, case.exit, "{}", case.name);
    }
    // With the scope, the same call reaches the method.
    let mut socket = open(&own, port, &["orchestration:read".to_owned()]).await?;
    let exit = call(&mut socket, 99, "server.probe", &json!({})).await?;
    assert_eq!(exit["_tag"], "Success");
    Ok(())
}

#[tokio::test]
async fn shadow_rpcs_require_management_and_never_create_an_installation() -> TestResult {
    use tern_protocol::provider_setup::{CODEX_CREATE_SHADOW, CODEX_SHADOW_SUPPORT};
    let dir = tempfile::tempdir()?;
    let own = Own::open(dir.path(), dir.path())?;
    let port = serve_on_loopback(own.clone()).await?.port();
    let mut writer = open(&own, port, &["settings:write".into()]).await?;
    let mut manager = open(&own, port, &["providers:manage".into()]).await?;
    let input =
        json!({"displayName":"Work","idempotencyKey":"00000000-0000-4000-8000-000000000001"});
    let before = own.settings.current();
    for (tag, payload) in [
        (CODEX_SHADOW_SUPPORT, json!({})),
        (CODEX_CREATE_SHADOW, input.clone()),
    ] {
        let denied = call(&mut writer, 1, tag, &payload).await?;
        assert_eq!(
            denied["cause"][0]["error"]["requiredPermission"],
            "providers:manage"
        );
    }
    let support = call(&mut manager, 2, CODEX_SHADOW_SUPPORT, &json!({})).await?;
    assert_eq!(support["value"], json!({"supported":false}));
    let denied = call(&mut manager, 3, CODEX_CREATE_SHADOW, &input).await?;
    assert_eq!(denied["_tag"], "Failure");
    assert_eq!(own.settings.current(), before);
    assert!(!dir.path().join("tools/codex").exists());
    assert!(!dir.path().join("userdata/codex-shadows").exists());
    Ok(())
}
