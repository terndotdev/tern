//! Large answers in gzip, for a client that asks: a socket whose address has `compression=gzip`,
//! and a request for an older page of a thread with `Accept-Encoding`. tern's desktop app asks for
//! it only on that page, so its socket stays as it was.

use std::io::Read;

use flate2::read::GzDecoder;
use futures_util::StreamExt;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;

use crate::common::*;
use crate::own_thread_reads::{history_path, recorded_server};

const SHELL: &str = "orchestration.subscribeShell";
const THREAD: &str = "orchestration.subscribeThread";
const ARCHIVED: &str = "orchestration.getArchivedShellSnapshot";

/// A message as the client reads it, and whether it came compressed.
async fn read(socket: &mut Socket) -> TestResult<(Value, bool)> {
    loop {
        let message = tokio::time::timeout(PATIENCE, socket.next())
            .await
            .map_err(|_| "the server sent nothing")?
            .ok_or("the server closed the socket")??;
        match message {
            Message::Text(text) => return Ok((serde_json::from_str(&text)?, false)),
            Message::Binary(bytes) => {
                return Ok((serde_json::from_reader(GzDecoder::new(&*bytes))?, true));
            }
            _ => {}
        }
    }
}

/// The first answer to a call or stream, and whether it came compressed.
async fn first(address: &str, method: &str, payload: &Value) -> TestResult<(Value, bool)> {
    let mut socket = open(address).await?;
    start_stream(&mut socket, 1, method, payload).await?;
    read(&mut socket).await
}

/// `address` as a client gives it that reads compressed messages.
fn asking(address: &str) -> String {
    address.replacen("/ws", "/ws?compression=gzip", 1)
}

/// The size from which an answer is compressed (`LARGE` in `src/own/compression.rs`).
const LARGE: usize = 16 * 1024;

#[tokio::test(flavor = "multi_thread")]
async fn snapshots_are_compressed_for_who_asks_and_hold_the_same() -> TestResult {
    let dir = tempfile::tempdir()?;
    let (_own, address) = recorded_server(dir.path()).await?;
    // Enough threads for a long list.
    let mut socket = open(&address).await?;
    for index in 0..20 {
        let create = json!({
            "type": "thread.create", "commandId": format!("create-{index}"),
            "threadId": format!("another-{index}"), "projectId": "p-main",
            "title": format!("Another thread {index}"), "createdBy": "user",
            "creationSource": "web", "modelSelection": { "instanceId": "codex", "model": "m" },
            "runtimeMode": "approval-required", "interactionMode": "default",
            "branch": null, "worktreePath": null,
        });
        let exit = call(
            &mut socket,
            index + 1,
            "orchestration.dispatchCommand",
            &create,
        )
        .await?;
        assert_eq!(exit["_tag"], "Success", "{exit}");
    }
    let thread = json!({ "threadId": "t-show", "requestCompletionMarker": true });
    for (method, payload) in [
        (SHELL, json!({ "requestCompletionMarker": true })),
        (THREAD, thread),
    ] {
        let (text, compressed) = first(&address, method, &payload).await?;
        assert!(!compressed, "{method} was compressed for who did not ask");
        assert!(text.to_string().len() > LARGE, "{method} is not large");
        let (same, compressed) = first(&asking(&address), method, &payload).await?;
        assert!(compressed, "{method} was not compressed");
        // What follows the snapshot can come in the same message, when it is ready by then.
        assert_eq!(text["values"][0]["kind"], "snapshot", "{method}");
        assert_eq!(text["values"][0], same["values"][0], "{method}");
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn other_answers_stay_text_for_who_asks() -> TestResult {
    let dir = tempfile::tempdir()?;
    let (_own, address) = recorded_server(dir.path()).await?;
    let asking = asking(&address);
    // It is of the kind that is compressed, and short.
    let (_, compressed) = first(&asking, ARCHIVED, &json!({})).await?;
    assert!(!compressed);
    // It is long, and holds settings, which may be secret.
    let (config, compressed) = first(&asking, "subscribeServerConfig", &json!({})).await?;
    assert!(config.to_string().len() > LARGE, "the config is not large");
    assert!(!compressed);
    Ok(())
}

/// An HTTP answer's head in lower case, and its body as it came.
async fn fetch(port: u16, request: &str) -> TestResult<(String, Vec<u8>)> {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await?;
    let request = format!("{request}Host: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).await?;
    let mut answer = Vec::new();
    tokio::time::timeout(PATIENCE, stream.read_to_end(&mut answer))
        .await
        .map_err(|_| "the HTTP answer did not end")??;
    let end = answer
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .ok_or("the HTTP answer has no end of its head")?;
    let head = String::from_utf8_lossy(&answer[..end]).to_ascii_lowercase();
    Ok((head, answer.split_off(end + 4)))
}

#[tokio::test(flavor = "multi_thread")]
async fn an_older_page_is_compressed_for_who_takes_gzip_and_holds_the_same() -> TestResult {
    let dir = tempfile::tempdir()?;
    let (own, address) = recorded_server(dir.path()).await?;
    // The recorded messages are short.
    rusqlite::Connection::open(own.db.path())?.execute(
        "UPDATE orchestration_v2_projection_turn_items \
         SET payload_json = json_set(payload_json, '$.text', ?1) \
         WHERE thread_id = 't-paged' AND type = 'assistant_message'",
        ["A long answer. ".repeat(LARGE / 10)],
    )?;
    let (port, token) = recorded_endpoint(&address)?;
    let payload = json!({ "threadId": "t-paged", "acceptBoundedSnapshot": true });
    let (snapshot, _) = first(&address, THREAD, &payload).await?;
    let cursor = snapshot["values"][0]["historyCursor"]
        .as_str()
        .ok_or("the thread has no older page")?;
    let request = format!(
        "GET {} HTTP/1.1\r\nAuthorization: Bearer {token}\r\nX-Tern-Orchestration-Protocol: 2\r\n",
        history_path("t-paged", cursor)
    );
    let (head, plain) = fetch(port, &request).await?;
    assert!(head.starts_with("http/1.1 200"), "{head}");
    assert!(head.contains("vary: accept-encoding"), "{head}");
    assert!(!head.contains("content-encoding"), "{head}");
    assert!(plain.len() > LARGE, "the page is not large");

    let takes = format!("{request}Accept-Encoding: gzip, deflate, br\r\n");
    let (head, compressed) = fetch(port, &takes).await?;
    assert!(head.contains("content-encoding: gzip"), "{head}");
    assert!(compressed.len() < plain.len() / 2);
    let mut same = Vec::new();
    GzDecoder::new(&*compressed).read_to_end(&mut same)?;
    assert_eq!(same, plain);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_head_request_for_a_page_gets_its_headers_alone() -> TestResult {
    let dir = tempfile::tempdir()?;
    let (_own, address) = start_own(dir.path()).await?;
    let (port, _) = recorded_endpoint(&address)?;
    let (_, page) = fetch(port, "GET / HTTP/1.1\r\n").await?;
    let (head, body) = fetch(port, "HEAD / HTTP/1.1\r\n").await?;
    assert!(head.starts_with("http/1.1 200"), "{head}");
    assert!(
        head.contains(&format!("content-length: {}", page.len())),
        "{head}"
    );
    assert!(!page.is_empty());
    assert!(body.is_empty());
    Ok(())
}
