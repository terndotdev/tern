//! The listener for clients on other computers, as one meets it behind what ends TLS: the routes
//! it has and has not, pairing as a browser and as tern's app do, what a session may do there
//! whatever it was granted, and what guessing codes leads to.

use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt;
use serde_json::{Value, json};
use tern_server::own::access::{GRANT_SCOPES, STANDARD_SCOPES};
use tern_server::own::{self, Own};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::net::TcpListener;
use tokio::process::Command;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

use crate::common::{
    PATIENCE, Socket, TestResult, call, connect, connect_with_status, serve_on_loopback,
};
use crate::own_access::{http_with, pairing_form, session_id};

const SERVER: &str = env!("CARGO_BIN_EXE_tern-server");
/// The address a client dialed, which what ends TLS passes on.
pub const HOST: &str = "home.example.ts.net";
pub const PAGE: &str = "https://home.example.ts.net";
/// Two visitors, as what ends TLS names them.
pub const PHONE: &str = "203.0.113.7";
pub const STRANGER: &str = "198.51.100.9";

/// When a stranger guesses codes, on the clock the test sets.
pub const GUESSED_AT: i64 = 1_798_675_200_000; // 2026-12-31T00:00:00Z

pub struct Server {
    pub own: Arc<Own>,
    pub local: u16,
    pub remote: u16,
}

pub async fn start(dir: &Path) -> TestResult<Server> {
    start_with(dir, own::remote::bind("127.0.0.1:0").await?).await
}

/// A server that takes remote clients on `listener`.
pub async fn start_with(dir: &Path, listener: TcpListener) -> TestResult<Server> {
    let own = Own::open(dir, dir)?;
    let local = serve_on_loopback(own.clone()).await?.port();
    let remote = listener.local_addr()?.port();
    let started = own.remote.serve(&own, listener).await;
    started.map_err(|error| format!("serve remote clients: {error:?}"))?;
    // The first request waits until the environment is described.
    let described = async {
        while own.environment().is_none() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    tokio::time::timeout(PATIENCE, described)
        .await
        .map_err(|_| "the test server did not describe itself")?;
    Ok(Server { own, local, remote })
}

pub fn now_ms() -> i64 {
    jiff::Timestamp::now().as_millisecond()
}

impl Server {
    fn code(&self, scopes: &[&str]) -> TestResult<String> {
        let scopes: Vec<String> = scopes.iter().map(|&scope| scope.to_owned()).collect();
        let link = self
            .own
            .access
            .create_link(&scopes, None, 60_000, now_ms())
            .map_err(|error| format!("create test link: {error:?}"))?;
        Ok(link.credential)
    }

    /// Asks to pair from `source`, as a page of the server does.
    pub async fn pair(&self, source: &str, code: &str) -> TestResult<(u16, String, Value)> {
        let headers = [
            ("Host", HOST),
            ("Origin", PAGE),
            ("X-Forwarded-For", source),
        ];
        let form = pairing_form(code);
        let (status, head, body) =
            http_with(self.remote, "POST", "/oauth/token", &headers, &form).await?;
        Ok((status, head, serde_json::from_str(&body)?))
    }

    pub async fn token(&self, scopes: &[&str]) -> TestResult<String> {
        let (status, _, answer) = self.pair(PHONE, &self.code(scopes)?).await?;
        assert_eq!(status, 200, "{answer}");
        Ok(answer["access_token"]
            .as_str()
            .ok_or("pairing response has no token")?
            .to_owned())
    }

    /// Opens a socket as a browser does, which cannot send its token with one.
    pub async fn open_as_a_browser(&self, token: &str) -> TestResult<Socket> {
        let bearer = format!("Bearer {token}");
        let headers = [("Host", HOST), ("Origin", PAGE), ("Authorization", &bearer)];
        let path = "/api/auth/websocket-ticket/rpc";
        let (status, _, body) = http_with(self.remote, "POST", path, &headers, "").await?;
        assert_eq!(status, 200, "{body}");
        let ticket: Value = serde_json::from_str(&body)?;
        let ticket = ticket["ticket"].as_str().ok_or("no ticket")?;
        let address = format!("ws://127.0.0.1:{}/ws?wsTicket={ticket}", self.remote);
        let mut request = address.into_client_request()?;
        request.headers_mut().insert("host", HOST.parse()?);
        request.headers_mut().insert("origin", PAGE.parse()?);
        Ok(tokio_tungstenite::connect_async(request).await?.0)
    }
}

/// The scope a refused call says it lacked.
fn lacked(exit: &Value) -> &Value {
    &exit["cause"][0]["error"]["requiredPermission"]
}

#[tokio::test]
async fn a_remote_client_finds_only_the_routes_it_needs() -> TestResult {
    let dir = tempfile::tempdir()?;
    let server = start(dir.path()).await?;
    let status = async |port, method, path| -> TestResult<u16> {
        Ok(http_with(port, method, path, &[("Host", HOST)], "")
            .await?
            .0)
    };
    // Agents and MCP clients reach their tools on this computer only.
    assert_eq!(status(server.local, "POST", "/mcp").await?, 401);
    assert_eq!(status(server.remote, "POST", "/mcp").await?, 404);
    for path in ["/api/auth/pairing-token", "/api/auth/clients", "/unknown"] {
        assert_eq!(status(server.remote, "POST", path).await?, 404, "{path}");
    }
    for (method, path) in [
        ("GET", "/ws"),
        ("GET", "/api/orchestration/threads/thread/history?cursor=c"),
        ("GET", "/api/device-hub/api/devices"),
        ("POST", "/api/auth/websocket-ticket/rpc"),
    ] {
        assert_eq!(status(server.remote, method, path).await?, 401, "{path}");
    }

    // Anyone may ask what the server is, so it does not say whose computer it is.
    let path = "/.well-known/tern/environment";
    let descriptor = async |port| -> TestResult<Value> {
        let (status, _, body) = http_with(port, "GET", path, &[("Host", HOST)], "").await?;
        assert_eq!(status, 200);
        Ok(serde_json::from_str(&body)?)
    };
    let (local, remote) = (
        descriptor(server.local).await?,
        descriptor(server.remote).await?,
    );
    let environment = server.own.environment().ok_or("not described")?;
    assert_eq!(local["label"], environment.label.as_str());
    assert_eq!(remote["label"], "tern");
    assert_eq!(remote["platform"].get("machine"), None);
    assert_eq!(remote["environmentId"], local["environmentId"]);
    assert_eq!(remote["capabilities"], local["capabilities"]);
    Ok(())
}

#[tokio::test]
async fn a_remote_session_never_administers_the_server_whatever_its_code_grants() -> TestResult {
    let dir = tempfile::tempdir()?;
    let server = start(dir.path()).await?;
    let (status, _, answer) = server.pair(PHONE, &server.code(GRANT_SCOPES)?).await?;
    assert_eq!(status, 200, "{answer}");
    let granted = answer["scope"].as_str().ok_or("no scope")?;
    for scope in ["settings:write", "providers:manage", "access:write"] {
        assert!(!granted.contains(scope), "{granted}");
    }
    assert!(granted.contains("terminal:operate"), "{granted}");
    // A code for administering alone gives a remote client nothing, and is not spent.
    let code = server.code(&["access:write"])?;
    assert_eq!(server.pair(PHONE, &code).await?.0, 400);
    let form = pairing_form(&code);
    let local = http_with(server.local, "POST", "/oauth/token", &[], &form).await?;
    assert_eq!(local.0, 200);

    // A session paired on this computer keeps its scopes there, and loses them out here.
    let session = server
        .own
        .access
        .issue_cli_session("laptop", now_ms())
        .map_err(|error| format!("issue test session: {error:?}"))?;
    assert_eq!(session.scopes.len(), STANDARD_SCOPES.len());
    let mut socket = server.open_as_a_browser(&session.token).await?;
    let probe = call(&mut socket, 1, "server.probe", &json!({})).await?;
    assert_eq!(probe["_tag"], "Success", "{probe}");
    let patch = json!({ "patch": { "enableAssistantStreaming": false } });
    let refused = call(&mut socket, 2, "server.updateSettings", &patch).await?;
    assert_eq!(lacked(&refused), "settings:write", "{refused}");
    let publishing = json!({ "patch": { "workflowAutonomy": { "confirmPublishing": "never" } } });
    let refused = call(&mut socket, 5, "server.updateSettings", &publishing).await?;
    assert_eq!(lacked(&refused), "settings:write", "{refused}");
    let mcp = json!({ "patch": { "mcpServers": {} } });
    let refused = call(&mut socket, 3, "server.updateSettings", &mcp).await?;
    assert_eq!(lacked(&refused), "providers:manage", "{refused}");
    // Nor can it stand in for the app that shares this computer's windows.
    let share = json!({ "window": null });
    let refused = call(&mut socket, 4, "macApp.share", &share).await?;
    assert_eq!(refused["cause"][0]["error"]["_tag"], "MacAppError");
    Ok(())
}

#[tokio::test]
async fn the_apps_own_session_is_refused_from_outside() -> TestResult {
    let dir = tempfile::tempdir()?;
    let server = start(dir.path()).await?;
    let app = server
        .own
        .access
        .issue_app_session(now_ms())
        .map_err(|error| format!("issue test app session: {error:?}"))?;
    let address = |port| format!("ws://127.0.0.1:{port}/ws");
    connect(&address(server.local), &app.token).await?;
    let refused = connect_with_status(&address(server.remote), Some(&app.token)).await?;
    assert_eq!(refused.err(), Some(401));
    let bearer = format!("Bearer {}", app.token);
    let path = "/api/auth/websocket-ticket/rpc";
    let headers = [("Host", HOST), ("Authorization", &bearer)];
    let ticket = http_with(server.remote, "POST", path, &headers, "").await?;
    assert_eq!(ticket.0, 401);
    Ok(())
}

#[tokio::test]
async fn another_sites_page_is_refused() -> TestResult {
    let dir = tempfile::tempdir()?;
    let server = start(dir.path()).await?;
    let token = server.token(&["orchestration:read"]).await?;
    let bearer = format!("Bearer {token}");
    let ticket = async |origin: &str| -> TestResult<u16> {
        let headers = [
            ("Host", HOST),
            ("Origin", origin),
            ("Authorization", &bearer),
        ];
        let path = "/api/auth/websocket-ticket/rpc";
        Ok(http_with(server.remote, "POST", path, &headers, "")
            .await?
            .0)
    };
    assert_eq!(ticket(PAGE).await?, 200);
    assert_eq!(ticket("https://evil.example").await?, 403);
    assert_eq!(ticket("null").await?, 403);
    Ok(())
}

#[tokio::test]
async fn revoking_a_device_closes_its_connection_at_once() -> TestResult {
    let dir = tempfile::tempdir()?;
    let server = start(dir.path()).await?;
    let token = server.token(&["orchestration:read"]).await?;
    let mut socket = server.open_as_a_browser(&token).await?;
    assert!(
        server
            .own
            .access
            .revoke(&session_id(&token)?, now_ms())
            .map_err(|error| format!("revoke test session: {error:?}"))?
    );
    let closed = async { while let Some(Ok(_)) = socket.next().await {} };
    tokio::time::timeout(PATIENCE, closed)
        .await
        .map_err(|_| "the revoked device's socket stayed open")?;
    let address = format!("ws://127.0.0.1:{}/ws", server.remote);
    let refused = connect_with_status(&address, Some(&token)).await?;
    assert_eq!(refused.err(), Some(401));
    Ok(())
}

#[tokio::test]
async fn guessing_codes_is_limited_and_then_refused() -> TestResult {
    let dir = tempfile::tempdir()?;
    let server = start(dir.path()).await?;
    let code = server.code(&["orchestration:read"])?;
    server.own.remote.set_clock(|| GUESSED_AT);
    for _ in 0..5 {
        assert_eq!(server.pair(STRANGER, "WRQNGCQDE234").await?.0, 401);
    }
    // Even the right code is not looked at until the wait is over.
    let (status, head, answer) = server.pair(STRANGER, &code).await?;
    assert_eq!(status, 429, "{answer}");
    assert_eq!(answer["_tag"], "EnvironmentRateLimitedError");
    let seconds = answer["retryAfterSeconds"].as_i64().ok_or("no wait")?;
    assert_eq!(seconds, 30);
    assert!(
        head.to_lowercase()
            .contains(&format!("retry-after: {seconds}")),
        "{head}"
    );
    // Someone elsewhere pairs meanwhile, with the code still unspent.
    assert_eq!(server.pair(PHONE, &code).await?.0, 200);
    Ok(())
}

#[tokio::test]
async fn a_device_connects_while_others_at_its_address_are_refused() -> TestResult {
    let dir = tempfile::tempdir()?;
    let server = start(dir.path()).await?;
    let token = server.token(&["orchestration:read"]).await?;
    let ticket = async |token: &str| -> TestResult<u16> {
        let bearer = format!("Bearer {token}");
        let headers = [
            ("Host", HOST),
            ("X-Forwarded-For", PHONE),
            ("Authorization", &bearer),
        ];
        let path = "/api/auth/websocket-ticket/rpc";
        Ok(http_with(server.remote, "POST", path, &headers, "")
            .await?
            .0)
    };
    let mut refused = Vec::new();
    for _ in 0..21 {
        refused.push(ticket("not.atoken").await?);
    }
    assert_eq!(refused.first(), Some(&401));
    assert_eq!(refused.last(), Some(&429));
    assert_eq!(ticket(&token).await?, 200);
    Ok(())
}

/// Runs `tern-server` with `args` to its end.
async fn run(args: &[&str], dir: &Path) -> TestResult<std::process::Output> {
    let mut command = Command::new(SERVER);
    command.args(args).arg(dir).kill_on_drop(true);
    Ok(tokio::time::timeout(PATIENCE, command.output())
        .await
        .map_err(|_| "tern-server did not end in time")??)
}

#[tokio::test]
async fn the_remote_listener_stays_on_this_computer() -> TestResult {
    let dir = tempfile::tempdir()?;
    let args = [
        "--listen",
        "127.0.0.1:0",
        "--listen-remote",
        "0.0.0.0:0",
        "--own",
    ];
    let refused = run(&args, dir.path()).await?;
    assert!(!refused.status.success());
    let error = String::from_utf8_lossy(&refused.stderr);
    assert!(
        error.contains("--listen-remote takes an address on this computer"),
        "{error}"
    );

    let mut child = Command::new(SERVER)
        .args([
            "--listen",
            "127.0.0.1:0",
            "--listen-remote",
            "127.0.0.1:0",
            "--no-dev-session",
            "--exit-with-stdin",
            "--own",
        ])
        .arg(dir.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    let mut lines = BufReader::new(child.stdout.take().ok_or("stdout was not piped")?).lines();
    let mut line = async || -> TestResult<String> {
        Ok(tokio::time::timeout(PATIENCE, lines.next_line())
            .await
            .map_err(|_| "tern-server did not say where it listens")??
            .ok_or("tern-server ended before it listened")?)
    };
    let first = line().await?;
    assert!(
        first.starts_with("tern-server listening on http://127.0.0.1:"),
        "{first}"
    );
    let second = line().await?;
    let port = second
        .strip_prefix("tern-server listening for remote clients on http://127.0.0.1:")
        .ok_or_else(|| format!("unexpected line {second}"))?
        .parse()?;
    let path = "/.well-known/tern/environment";
    assert_eq!(http_with(port, "GET", path, &[], "").await?.0, 200);
    Ok(())
}

#[tokio::test]
async fn a_code_lets_a_device_read_unless_told_otherwise() -> TestResult {
    let dir = tempfile::tempdir()?;
    let scopes = async |extra: &[&str]| -> TestResult<Vec<String>> {
        let mut args = vec!["auth", "pairing", "create", "--json"];
        args.extend(extra);
        args.push("--base-dir");
        let minted = run(&args, dir.path()).await?;
        let stderr = String::from_utf8_lossy(&minted.stderr).into_owned();
        assert!(minted.status.success(), "{stderr}");
        let minted: Value = serde_json::from_slice(&minted.stdout)?;
        Ok(serde_json::from_value(minted["scopes"].clone())?)
    };
    assert_eq!(scopes(&[]).await?, ["orchestration:read"]);
    assert_eq!(
        scopes(&["--access", "reply"]).await?,
        ["orchestration:read", "orchestration:operate"]
    );
    let full = scopes(&["--access", "full"]).await?;
    assert!(full.contains(&"filesystem:write".to_owned()), "{full:?}");
    assert!(!full.contains(&"settings:write".to_owned()), "{full:?}");
    assert_eq!(
        scopes(&["--scope", "settings:write"]).await?,
        ["settings:write"]
    );
    let both = [
        "auth",
        "pairing",
        "create",
        "--access",
        "read",
        "--scope",
        "settings:write",
        "--base-dir",
    ];
    assert_eq!(run(&both, dir.path()).await?.status.code(), Some(2));
    Ok(())
}
