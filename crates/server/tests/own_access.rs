//! Own mode's auth as a client meets it: a pairing code minted with `tern-server auth pairing
//! create` while own mode serves the folder, traded for a session as tern trades it, a socket
//! opened with it, and closed when the session is revoked; the environment descriptor; and the
//! runtime file `tern-server --own` keeps while it listens.

use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt;
use serde_json::Value;
use tern_server::own::{self, Own};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

const SERVER: &str = env!("CARGO_BIN_EXE_tern-server");

async fn start(dir: &Path) -> (Arc<Own>, u16) {
    let own = Own::open(dir, dir).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(own::serve(listener, own.clone()));
    (own, port)
}

/// One HTTP request: the status and body of its answer.
async fn http(port: u16, method: &str, path: &str, body: &str) -> (u16, String) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let request = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\
         Content-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut response = String::new();
    tokio::time::timeout(
        Duration::from_secs(10),
        stream.read_to_string(&mut response),
    )
    .await
    .unwrap()
    .unwrap();
    let (head, body) = response.split_once("\r\n\r\n").unwrap();
    let status = head.split(' ').nth(1).unwrap().parse().unwrap();
    (status, body.to_owned())
}

/// Trades `code` for a session as tern's connect form does.
async fn pair(port: u16, code: &str) -> (u16, Value) {
    let form = url::form_urlencoded::Serializer::new(String::new())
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
        .finish();
    let (status, body) = http(port, "POST", "/oauth/token", &form).await;
    (status, serde_json::from_str(&body).unwrap())
}

async fn connect(
    port: u16,
    token: &str,
) -> Result<tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<TcpStream>>, u16> {
    let mut request = format!("ws://127.0.0.1:{port}/ws")
        .into_client_request()
        .unwrap();
    request
        .headers_mut()
        .insert("authorization", format!("Bearer {token}").parse().unwrap());
    match tokio_tungstenite::connect_async(request).await {
        Ok((socket, _)) => Ok(socket),
        Err(tokio_tungstenite::tungstenite::Error::Http(response)) => {
            Err(response.status().as_u16())
        }
        Err(error) => panic!("{error}"),
    }
}

/// The session id a token names.
fn session_id(token: &str) -> String {
    let payload = token.split('.').next().unwrap();
    let standard: String = payload
        .chars()
        .map(|c| match c {
            '-' => '+',
            '_' => '/',
            c => c,
        })
        .collect();
    let alphabet = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let (mut bits, mut count, mut bytes) = (0_u32, 0, Vec::new());
    for byte in standard.bytes() {
        bits = (bits << 6) | alphabet.iter().position(|c| *c == byte).unwrap() as u32;
        count += 6;
        if count >= 8 {
            count -= 8;
            bytes.push((bits >> count) as u8);
        }
    }
    let claims: Value = serde_json::from_slice(&bytes).unwrap();
    claims["sid"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn a_minted_code_pairs_once_and_revocation_closes_the_socket() {
    let dir = tempfile::tempdir().unwrap();
    let (own, port) = start(dir.path()).await;

    // Minted from another process while own mode holds the folder, as tern mints one.
    let output = Command::new(SERVER)
        .args(["auth", "pairing", "create", "--base-dir"])
        .arg(dir.path())
        .args(["--json", "--label", "tern", "--ttl", "2m"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let minted: Value = serde_json::from_slice(&output.stdout).unwrap();
    let code = minted["credential"].as_str().unwrap();
    assert_eq!(minted["label"], "tern");

    let (status, answer) = pair(port, code).await;
    assert_eq!(status, 200, "{answer}");
    assert_eq!(answer["token_type"], "Bearer");
    let token = answer["access_token"].as_str().unwrap();
    // A code works once.
    assert_eq!(pair(port, code).await.0, 401);

    let mut socket = connect(port, token).await.unwrap();
    assert!(own.access.revoke(&session_id(token), 0).unwrap());
    let closed = tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(Ok(message)) = socket.next().await {
            if message.is_close() {
                return;
            }
        }
    })
    .await;
    assert!(closed.is_ok(), "the revoked session's socket stayed open");
    assert_eq!(connect(port, token).await.err(), Some(401));
}

#[tokio::test]
async fn the_descriptor_names_the_folders_environment() {
    let dir = tempfile::tempdir().unwrap();
    let (_own, port) = start(dir.path()).await;
    let (status, body) = http(port, "GET", "/.well-known/tern/environment", "").await;
    assert_eq!(status, 200);
    let descriptor: Value = serde_json::from_str(&body).unwrap();
    let id = std::fs::read_to_string(dir.path().join("userdata/environment-id")).unwrap();
    assert_eq!(descriptor["environmentId"], id.trim());
    assert_eq!(descriptor["orchestrationProtocolVersion"], 2);
    assert_eq!(descriptor["capabilities"]["accessTokenRenewal"], true);
    // An app from before #910 asks at the former route.
    let former = http(port, "GET", "/.well-known/t3/environment", "").await;
    assert_eq!(former, (200, body));
}

#[test]
fn own_mode_keeps_a_runtime_file_while_it_listens() {
    let dir = tempfile::tempdir().unwrap();
    let mut child = Command::new(SERVER)
        .args(["--listen", "127.0.0.1:0", "--no-dev-session", "--own"])
        .arg(dir.path())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let port: u16 = line.trim().rsplit(':').next().unwrap().parse().unwrap();
    let file = dir.path().join("userdata/server-runtime.json");
    let runtime: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(runtime["port"], port);
    assert_eq!(runtime["pid"], child.id());
    assert_eq!(runtime["origin"], format!("http://127.0.0.1:{port}"));

    terminate(child.id());
    child.wait().unwrap();
    assert!(!file.exists(), "the runtime file outlived the server");
}

fn terminate(pid: u32) {
    Command::new("kill")
        .args(["-TERM", &pid.to_string()])
        .status()
        .unwrap();
}
