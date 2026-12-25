//! Own mode's auth as a client meets it: a pairing code minted with `tern-server auth pairing
//! create` while own mode serves the folder, traded for a session as tern trades it, a socket
//! opened with it, and closed when the session is revoked; the environment descriptor; and the
//! runtime file `tern-server --own` keeps while it listens.

use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt;
use serde_json::Value;
use tern_server::own::Own;
use tern_server_wire::encoding::base64url;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::process::Command;

use crate::common::{TestResult, connect, connect_with_status, serve_on_loopback};

const SERVER: &str = env!("CARGO_BIN_EXE_tern-server");

async fn start(dir: &Path) -> TestResult<(Arc<Own>, u16)> {
    let own = Own::open(dir, dir)?;
    let address = serve_on_loopback(own.clone()).await?;
    Ok((own, address.port()))
}

/// One HTTP request: the status and body of its answer.
async fn http(port: u16, method: &str, path: &str, body: &str) -> TestResult<(u16, String)> {
    let (status, _, body) = http_with(port, method, path, &[], body).await?;
    Ok((status, body))
}

/// One HTTP request with `headers`: the status, head and body of its answer.
pub async fn http_with(
    port: u16,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> TestResult<(u16, String, String)> {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await?;
    let mut request = format!(
        "{method} {path} HTTP/1.1\r\nConnection: close\r\n\
         Content-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\n",
        body.len()
    );
    if !headers.iter().any(|(name, _)| *name == "Host") {
        request.push_str(&format!("Host: 127.0.0.1:{port}\r\n"));
    }
    for (name, value) in headers {
        request.push_str(&format!("{name}: {value}\r\n"));
    }
    request.push_str("\r\n");
    request.push_str(body);
    stream.write_all(request.as_bytes()).await?;
    let mut response = String::new();
    tokio::time::timeout(
        Duration::from_secs(10),
        stream.read_to_string(&mut response),
    )
    .await
    .map_err(|_| "timed out waiting for the test HTTP response")??;
    let (head, body) = response
        .split_once("\r\n\r\n")
        .ok_or("test HTTP response ended before its header terminator")?;
    let status = head
        .split_ascii_whitespace()
        .nth(1)
        .ok_or("test HTTP response has no status code")?
        .parse()?;
    Ok((status, head.to_owned(), body.to_owned()))
}

/// Trades `code` for a session as tern's connect form does.
async fn pair(port: u16, code: &str) -> TestResult<(u16, Value)> {
    let (status, body) = http(port, "POST", "/oauth/token", &pairing_form(code)).await?;
    Ok((status, serde_json::from_str(&body)?))
}

/// What tern's connect form sends to pair with `code`.
pub fn pairing_form(code: &str) -> String {
    url::form_urlencoded::Serializer::new(String::new())
        .append_pair(
            "grant_type",
            "urn:ietf:params:oauth:grant-type:token-exchange",
        )
        .append_pair("subject_token", code)
        .append_pair(
            "subject_token_type",
            "urn:tern:params:oauth:token-type:environment-bootstrap",
        )
        .append_pair(
            "requested_token_type",
            "urn:ietf:params:oauth:token-type:access_token",
        )
        .append_pair("client_label", "tern")
        .append_pair("client_device_type", "desktop")
        .append_pair("client_os", "macOS")
        .finish()
}

/// The session id a token names.
pub fn session_id(token: &str) -> TestResult<String> {
    let (payload, _) = token
        .split_once('.')
        .ok_or("test session token has no separator")?;
    let bytes = base64url(payload).ok_or("test session token payload is not base64url")?;
    let claims: Value = serde_json::from_slice(&bytes)?;
    Ok(claims["sid"]
        .as_str()
        .ok_or("test session token has no id")?
        .to_owned())
}

#[tokio::test]
async fn a_minted_code_pairs_once_and_revocation_closes_the_socket() -> TestResult {
    let dir = tempfile::tempdir()?;
    let (own, port) = start(dir.path()).await?;

    // Minted from another process while own mode holds the folder, as tern mints one.
    let mut mint = Command::new(SERVER);
    mint.kill_on_drop(true);
    mint.args(["auth", "pairing", "create", "--base-dir"])
        .arg(dir.path())
        .args(["--json", "--label", "tern", "--ttl", "2m"]);
    let output = tokio::time::timeout(Duration::from_secs(10), mint.output())
        .await
        .map_err(|_| "test server did not mint a pairing code in time")??;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let minted: Value = serde_json::from_slice(&output.stdout)?;
    let code = minted["credential"]
        .as_str()
        .ok_or("minted response has no pairing code")?;
    assert_eq!(minted["label"], "tern");

    let (status, answer) = pair(port, code).await?;
    assert_eq!(status, 200, "{answer}");
    assert_eq!(answer["token_type"], "Bearer");
    let token = answer["access_token"]
        .as_str()
        .ok_or("pairing response has no token")?;
    // A code works once.
    assert_eq!(pair(port, code).await?.0, 401);

    let address = format!("ws://127.0.0.1:{port}/ws");
    let mut socket = connect(&address, token).await?;
    assert!(
        own.access
            .revoke(&session_id(token)?, 0)
            .map_err(|error| format!("revoke test session: {error:?}"))?
    );
    let closed = tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(Ok(message)) = socket.next().await {
            if message.is_close() {
                return;
            }
        }
    })
    .await;
    assert!(closed.is_ok(), "the revoked session's socket stayed open");
    assert_eq!(
        connect_with_status(&address, Some(token)).await?.err(),
        Some(401)
    );
    Ok(())
}

#[tokio::test]
async fn the_descriptor_names_the_folders_environment() -> TestResult {
    let dir = tempfile::tempdir()?;
    let (_own, port) = start(dir.path()).await?;
    let (status, body) = http(port, "GET", "/.well-known/tern/environment", "").await?;
    assert_eq!(status, 200);
    let descriptor: Value = serde_json::from_str(&body)?;
    let id = std::fs::read_to_string(dir.path().join("userdata/environment-id"))?;
    assert_eq!(descriptor["environmentId"], id.trim());
    assert_eq!(descriptor["orchestrationProtocolVersion"], 2);
    assert_eq!(descriptor["capabilities"]["accessTokenRenewal"], true);
    // An app from before #910 asks at the former route.
    let former = http(port, "GET", "/.well-known/t3/environment", "").await?;
    assert_eq!(former, (200, body));
    Ok(())
}

#[tokio::test]
async fn own_mode_keeps_a_runtime_file_while_it_listens() -> TestResult {
    let dir = tempfile::tempdir()?;
    let mut child = Command::new(SERVER)
        .args(["--listen", "127.0.0.1:0", "--no-dev-session", "--own"])
        .arg(dir.path())
        .arg("--exit-with-stdin")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    let mut stdout = BufReader::new(child.stdout.take().ok_or("server stdout was not piped")?);
    let mut line = String::new();
    tokio::time::timeout(Duration::from_secs(10), stdout.read_line(&mut line))
        .await
        .map_err(|_| "test server did not announce its listener")??;
    let port: u16 = line
        .trim()
        .rsplit_once(':')
        .ok_or("missing listener port")?
        .1
        .parse()?;
    let pid = child.id().ok_or("test server already exited")?;
    let file = dir.path().join("userdata/server-runtime.json");
    let runtime: Value = serde_json::from_str(&std::fs::read_to_string(&file)?)?;
    assert_eq!(runtime["port"], port);
    assert_eq!(runtime["pid"], pid);
    assert_eq!(runtime["origin"], format!("http://127.0.0.1:{port}"));

    // Windows has no SIGTERM: there the app closes its standard input.
    if cfg!(windows) {
        drop(child.stdin.take());
    } else {
        let mut terminate = Command::new("kill");
        terminate
            .args(["-TERM", &pid.to_string()])
            .kill_on_drop(true);
        let status = tokio::time::timeout(Duration::from_secs(10), terminate.status())
            .await
            .map_err(|_| "sending SIGTERM to the test server timed out")??;
        assert!(status.success(), "sending SIGTERM failed: {status}");
    }
    tokio::time::timeout(Duration::from_secs(10), child.wait())
        .await
        .map_err(|_| "test server did not exit once it was told to stop")??;
    assert!(!file.exists(), "the runtime file outlived the server");
    Ok(())
}

#[tokio::test]
async fn a_truncated_http_response_fails_the_fixture_request() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let server = async {
        let (mut peer, _) = listener.accept().await?;
        // Drain this request's headers, so closing the peer does not reset the connection.
        let mut headers = Vec::new();
        while !headers.ends_with(b"\r\n\r\n") {
            headers.push(peer.read_u8().await?);
        }
        peer.write_all(b"HTTP/1.1 200 OK\r\n").await?;
        peer.shutdown().await
    };
    let (response, sent) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(http(port, "GET", "/fixture", ""), server)
    })
    .await?;
    sent?;
    let Err(error) = response else {
        return Err("truncated fixture response reported success".into());
    };
    assert!(
        error
            .to_string()
            .contains("ended before its header terminator"),
        "{error}"
    );
    Ok(())
}
