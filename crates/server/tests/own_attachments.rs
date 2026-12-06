//! Own mode's attachment uploads, asset URLs and messages with attachments against upstream's:
//! `attachments.createUploadUrl` and its upload route, `assets.createUrl` and the asset route,
//! turns of the dev Replay agent whose messages carry the uploads, and the deletes of a thread
//! and of a fork that shows its files, compared answer by answer, HTTP response by response
//! (status, headers and body), table by table, file by file in the attachments folder, and item
//! by item of `orchestration.subscribeThread`.
//!
//! `differential` starts a scratch upstream server whose only provider is the Replay agent, with
//! `responseStreamingMode: "turn"`, copies its database once the project exists, runs the same
//! script through both, own mode with its provider bridge, and compares:
//!
//! ```sh
//! TERN_UPSTREAM_DIR=<installed checkout> TERN_NODE=<node 26.13.1> \
//! TERN_HARNESS_DIR=<scratch dir> [TERN_UPSTREAM_PORT=<port>] \
//! T3CODE_PROVIDER_COMMIT_BATCHING=false \
//!   cargo test -p tern-server --test own_attachments -- --ignored differential --nocapture
//! ```
//!
//! Each server signs with its own key and makes its own ids, so signatures, the uuids in
//! attachment ids, times, and the base folders are left out of the comparison, and a signed
//! URL's payload is compared decoded. Upstream's defects spell out the schema a payload failed;
//! own mode's name the method, so a defect compares as a defect.
//!
//! `measure` times the same calls through both in release builds: an upload URL, the upload, an
//! asset URL, fetching it, and a turn with an image.
//!
//! There is no recorded replay: a turn needs the Replay agent, which needs Node and upstream.

mod harness;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rusqlite::Connection;
use serde_json::{Value, json};
use tern_server::bridge;
use tern_server::own::{self, Own};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use harness::replay::*;
use harness::*;

const DISPATCH: &str = "orchestration.dispatchCommand";
const SUBSCRIBE: &str = "orchestration.subscribeThread";
const UPLOAD_URL: &str = "attachments.createUploadUrl";
const ASSET_URL: &str = "assets.createUrl";

fn turn_settings(node: &Path, checkout: &Path) -> Value {
    let mut settings = settings(node, checkout);
    settings["responseStreamingMode"] = json!("turn");
    settings
}

fn bridge_command(node: &Path, checkout: &Path, scratch: &Path) -> bridge::Command {
    let home = scratch.join("bridge-home");
    let tmp = scratch.join("bridge-tmp");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&tmp).unwrap();
    let path = format!("{}:/usr/bin:/bin", node.parent().unwrap().display());
    let mut command = own::source_bridge(node, checkout)
        .env("HOME", &home)
        .env("PATH", path)
        .env("TMPDIR", &tmp);
    command.clear_env = true;
    command
}

/// A 3 by 2 PNG.
fn png() -> Vec<u8> {
    fn chunk(kind: &[u8], data: &[u8]) -> Vec<u8> {
        let mut out = (data.len() as u32).to_be_bytes().to_vec();
        out.extend_from_slice(kind);
        out.extend_from_slice(data);
        let mut crc = 0xffff_ffff_u32;
        for byte in kind.iter().chain(data) {
            crc ^= u32::from(*byte);
            for _ in 0..8 {
                crc = if crc & 1 == 1 {
                    (crc >> 1) ^ 0xedb8_8320
                } else {
                    crc >> 1
                };
            }
        }
        out.extend_from_slice(&(!crc).to_be_bytes());
        out
    }
    let mut bytes = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut header = 3_u32.to_be_bytes().to_vec();
    header.extend_from_slice(&2_u32.to_be_bytes());
    header.extend_from_slice(&[8, 2, 0, 0, 0]);
    bytes.extend(chunk(b"IHDR", &header));
    // Two rows of three red pixels, stored without compression.
    let raw: Vec<u8> = (0..2)
        .flat_map(|_| [0, 255, 0, 0, 255, 0, 0, 255, 0, 0])
        .collect();
    let mut zlib = vec![0x78, 0x01, 0x01];
    zlib.extend_from_slice(&(raw.len() as u16).to_le_bytes());
    zlib.extend_from_slice(&(!(raw.len() as u16)).to_le_bytes());
    zlib.extend_from_slice(&raw);
    let (mut a, mut b) = (1_u32, 0_u32);
    for byte in &raw {
        a = (a + u32::from(*byte)) % 65521;
        b = (b + a) % 65521;
    }
    zlib.extend_from_slice(&((b << 16) | a).to_be_bytes());
    bytes.extend(chunk(b"IDAT", &zlib));
    bytes.extend(chunk(b"IEND", &[]));
    bytes
}

const NOTEBOOK: &str = r##"{"cells":[{"cell_type":"markdown","metadata":{},"source":["# Plan\n","Ship the upload route."]},{"cell_type":"code","metadata":{},"execution_count":1,"outputs":[],"source":["print('hi')"]}],"metadata":{},"nbformat":4,"nbformat_minor":5}"##;
const SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4"/>"#;

/// One server the script runs against.
struct Server {
    address: String,
    port: u16,
    base: PathBuf,
    db: PathBuf,
}

/// An HTTP answer as a client reads it.
struct Reply {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

/// Sends one request on its own connection and reads the whole answer.
async fn http(
    port: u16,
    method: &str,
    path: &str,
    headers: &[(&str, String)],
    body: &[u8],
) -> Reply {
    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .unwrap();
    let mut head =
        format!("{method} {path} HTTP/1.1\r\nhost: 127.0.0.1:{port}\r\nconnection: close\r\n");
    for (name, value) in headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes()).await.unwrap();
    // The server may answer and close before the body is all sent.
    let _ = stream.write_all(body).await;
    // A server that answers before reading the whole body may reset the connection after its
    // answer; what arrived is the answer.
    let mut raw = Vec::new();
    let read = async {
        let mut buffer = [0_u8; 16 * 1024];
        while let Ok(read) = stream.read(&mut buffer).await {
            if read == 0 {
                break;
            }
            raw.extend_from_slice(&buffer[..read]);
        }
    };
    tokio::time::timeout(Duration::from_secs(30), read)
        .await
        .expect("an answer in time");
    let split = raw
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .unwrap();
    let head = String::from_utf8_lossy(&raw[..split]).into_owned();
    let mut lines = head.split("\r\n");
    let status = lines
        .next()
        .unwrap()
        .split(' ')
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    let headers: Vec<(String, String)> = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(name, value)| (name.trim().to_ascii_lowercase(), value.trim().to_owned()))
        .collect();
    let mut body = raw[split + 4..].to_vec();
    let chunked = headers
        .iter()
        .any(|(name, value)| name == "transfer-encoding" && value.eq_ignore_ascii_case("chunked"));
    if chunked && method != "HEAD" {
        let mut decoded = Vec::new();
        let mut rest = &body[..];
        loop {
            let line_end = rest
                .windows(2)
                .position(|window| window == b"\r\n")
                .unwrap();
            let size =
                usize::from_str_radix(std::str::from_utf8(&rest[..line_end]).unwrap().trim(), 16)
                    .unwrap();
            rest = &rest[line_end + 2..];
            if size == 0 {
                break;
            }
            decoded.extend_from_slice(&rest[..size]);
            rest = &rest[size + 2..];
        }
        body = decoded;
    }
    Reply {
        status,
        headers,
        body,
    }
}

fn sha256(bytes: &[u8]) -> String {
    ring::digest::digest(&ring::digest::SHA256, bytes)
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Effect's `Base64Url.decode` of a token's payload.
fn decode_payload(payload: &str) -> Option<Value> {
    let mut bits = 0_u32;
    let mut count = 0;
    let mut out = Vec::new();
    for byte in payload.bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'-' => 62,
            b'_' => 63,
            _ => return None,
        };
        bits = (bits << 6) | u32::from(value);
        count += 6;
        if count >= 8 {
            count -= 8;
            out.push((bits >> count) as u8);
        }
    }
    serde_json::from_slice(&out).ok()
}

/// A signed URL with its payload decoded and its signature left out.
fn readable_url(url: &str) -> Value {
    let (prefix, rest) = if let Some(rest) = url.strip_prefix("/api/assets/") {
        ("/api/assets/", rest)
    } else if let Some(rest) = url.strip_prefix("/api/attachments/upload/") {
        ("/api/attachments/upload/", rest)
    } else {
        return json!(url);
    };
    let (token, name) = rest.split_once('/').unwrap_or((rest, ""));
    let payload = token.split('.').next().unwrap_or("");
    json!({ "route": prefix, "claims": decode_payload(payload), "name": name })
}

/// Makes a value comparable across the two servers: signed URLs decoded, base folders named
/// `/B`, defects reduced to their kind, and the workspace, times and uuids taken out.
fn comparable(value: &Value, server: &Server, root: &Path) -> String {
    fn walk(value: &Value) -> Value {
        match value {
            Value::Object(object) => Value::Object(
                object
                    .iter()
                    .map(|(key, value)| {
                        let value = match (key.as_str(), value) {
                            ("relativeUrl", Value::String(url)) => readable_url(url),
                            ("defect", Value::String(_)) => json!("<defect>"),
                            _ => walk(value),
                        };
                        (key.clone(), value)
                    })
                    .collect(),
            ),
            Value::Array(items) => Value::Array(items.iter().map(walk).collect()),
            other => other.clone(),
        }
    }
    let text = walk(value).to_string();
    let text = text.replace(&*server.base.to_string_lossy(), "/B");
    normalize(&text, root)
}

/// An HTTP answer as comparable JSON: status, the headers a client reads, and the body's hash
/// (its text, when it is short text).
fn reply_json(reply: &Reply) -> Value {
    let mut headers = BTreeMap::new();
    for (name, value) in &reply.headers {
        let value = match name.as_str() {
            "date" | "connection" | "keep-alive" | "transfer-encoding" => continue,
            // A stored file's time is its own on each server.
            "last-modified" => "<time>".to_owned(),
            "etag" if value.starts_with('"') => {
                let size = value
                    .trim_matches('"')
                    .split('-')
                    .next()
                    .unwrap_or("")
                    .to_owned();
                format!("\"{size}-<mtime>\"")
            }
            _ => value.clone(),
        };
        headers.insert(name.clone(), value);
    }
    // An empty body without a length reads as a length of zero.
    if reply.body.is_empty() && reply.status != 204 {
        headers
            .entry("content-length".to_owned())
            .or_insert_with(|| "0".to_owned());
    }
    let text = (reply.body.len() < 200)
        .then(|| String::from_utf8(reply.body.clone()).ok())
        .flatten();
    json!({ "status": reply.status, "headers": headers, "body": text.map_or_else(|| json!(sha256(&reply.body)), Value::String) })
}

/// One run of the script's state: what each upload was called.
#[derive(Default)]
struct Uploads {
    ids: BTreeMap<&'static str, String>,
}

struct Run<'a> {
    server: &'a Server,
    socket: Socket,
    id: u64,
    steps: Vec<(String, Value)>,
}

impl Run<'_> {
    async fn call(&mut self, step: &str, method: &str, payload: Value) -> Value {
        self.id += 1;
        let exit = call(&mut self.socket, self.id, method, &payload).await;
        self.steps.push((step.to_owned(), json!({ "exit": exit })));
        exit
    }

    async fn request(
        &mut self,
        step: &str,
        method: &str,
        path: &str,
        headers: &[(&str, String)],
        body: &[u8],
    ) -> Reply {
        let reply = http(self.server.port, method, path, headers, body).await;
        self.steps.push((step.to_owned(), reply_json(&reply)));
        reply
    }

    /// An upload URL, then the bytes sent to it.
    async fn upload(
        &mut self,
        uploads: &mut Uploads,
        key: &'static str,
        input: Value,
        bytes: &[u8],
    ) -> String {
        let exit = self
            .call(&format!("upload url {key}"), UPLOAD_URL, input)
            .await;
        let url = exit["value"]["relativeUrl"].as_str().unwrap().to_owned();
        uploads.ids.insert(
            key,
            exit["value"]["attachmentId"].as_str().unwrap().to_owned(),
        );
        self.request(
            &format!("upload {key}"),
            "POST",
            &url,
            &[("content-length", bytes.len().to_string())],
            bytes,
        )
        .await;
        url
    }

    /// An asset URL, then what it serves.
    async fn asset(&mut self, step: &str, resource: Value) -> Option<String> {
        let exit = self
            .call(
                &format!("asset url {step}"),
                ASSET_URL,
                json!({ "resource": resource }),
            )
            .await;
        let url = exit["value"]["relativeUrl"].as_str()?.to_owned();
        self.request(&format!("get {step}"), "GET", &url, &[], &[])
            .await;
        Some(url)
    }
}

fn message_with(thread: &str, command: &str, attachments: Value) -> Value {
    json!({
        "type": "message.dispatch",
        "commandId": command,
        "threadId": thread,
        "messageId": format!("m-{command}"),
        "text": "Look at these",
        "attachments": attachments,
        "createdBy": "user",
        "creationSource": "web",
        "dispatchMode": { "type": "start_immediately" },
        "deliveryIntent": "auto",
    })
}

/// The attachments folder: each file's name with its uuid taken out, and its contents' hash.
fn folder(server: &Server) -> Vec<String> {
    let mut files: Vec<String> = std::fs::read_dir(server.base.join("userdata/attachments"))
        .unwrap()
        .flatten()
        .map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let bytes = std::fs::read(entry.path()).unwrap();
            format!("{} {}", UUID.replace_all(&name, "<uuid>"), sha256(&bytes))
        })
        .collect();
    files.sort();
    files
}

/// Waits until the thread's runs settled and its effects ran.
async fn quiet(db: &Path, thread: &str, runs: usize) {
    settle(db, thread, runs).await;
    let started = Instant::now();
    loop {
        let busy: i64 = Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .and_then(|connection| {
                connection.query_row(
                    "SELECT COUNT(*) FROM orchestration_v2_effect_outbox \
                     WHERE thread_id = ?1 AND status IN ('pending', 'running')",
                    [thread],
                    |row| row.get(0),
                )
            })
            .unwrap_or(1);
        if busy == 0 {
            return;
        }
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "{thread}'s effects did not run"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// The attachments the thread's first user message stored.
fn stored_attachments(db: &Path, thread: &str) -> Vec<Value> {
    let connection =
        Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let payload: String = connection
        .query_row(
            "SELECT payload_json FROM orchestration_v2_projection_messages \
             WHERE thread_id = ?1 AND json_extract(payload_json, '$.role') = 'user' \
             ORDER BY created_at LIMIT 1",
            [thread],
            |row| row.get(0),
        )
        .unwrap();
    serde_json::from_str::<Value>(&payload).unwrap()["attachments"]
        .as_array()
        .cloned()
        .unwrap_or_default()
}

async fn script(server: &Server, root: &Path) -> (Vec<(String, Value)>, Vec<Value>) {
    let socket = open(&server.address).await;
    let mut run = Run {
        server,
        socket,
        id: 100,
        steps: Vec::new(),
    };
    let mut uploads = Uploads::default();
    let png = png();

    // Uploads.
    let png_url = run
        .upload(&mut uploads, "png", json!({ "type": "image", "name": "pixel.png", "mimeType": "image/png", "sizeBytes": png.len() }), &png)
        .await;
    let length = [("content-length", png.len().to_string())];
    run.request("upload png again", "POST", &png_url, &length, &png)
        .await;
    let mut other = png.clone();
    *other.last_mut().unwrap() ^= 1;
    run.request(
        "upload other bytes to the png",
        "POST",
        &png_url,
        &length,
        &other,
    )
    .await;
    let notes_url = run
        .call("upload url notes", UPLOAD_URL, json!({ "type": "file", "name": " notes.txt ", "mimeType": "text/plain", "sizeBytes": 5 }))
        .await["value"]["relativeUrl"]
        .as_str()
        .unwrap()
        .to_owned();
    run.request(
        "upload a short body",
        "POST",
        &notes_url,
        &[("content-length", "3".to_owned())],
        b"abc",
    )
    .await;
    run.request(
        "upload a long chunked body",
        "POST",
        &notes_url,
        &[("transfer-encoding", "chunked".to_owned())],
        b"7\r\nabcdefg\r\n0\r\n\r\n",
    )
    .await;
    run.request(
        "upload a short chunked body",
        "POST",
        &notes_url,
        &[("transfer-encoding", "chunked".to_owned())],
        b"3\r\nabc\r\n0\r\n\r\n",
    )
    .await;
    run.request(
        "upload notes",
        "POST",
        &notes_url,
        &[("content-length", "5".to_owned())],
        b"hello",
    )
    .await;
    // `steps` last held the notes upload; its id is in the URL.
    let notes_id = decode_payload(
        notes_url
            .trim_start_matches("/api/attachments/upload/")
            .split('.')
            .next()
            .unwrap(),
    )
    .unwrap()["attachmentId"]
        .as_str()
        .unwrap()
        .to_owned();
    uploads.ids.insert("notes", notes_id);
    run.upload(&mut uploads, "svg", json!({ "type": "file", "name": "draw", "mimeType": "image/svg+xml", "sizeBytes": SVG.len() }), SVG.as_bytes()).await;
    run.upload(&mut uploads, "notebook", json!({ "type": "file", "name": "plan.ipynb", "mimeType": "application/x-ipynb+json", "sizeBytes": NOTEBOOK.len() }), NOTEBOOK.as_bytes()).await;
    run.call(
        "upload url for an image type a provider does not take",
        UPLOAD_URL,
        json!({ "name": "a.bmp", "mimeType": "image/bmp", "sizeBytes": 5 }),
    )
    .await;
    run.call(
        "upload url for an empty file",
        UPLOAD_URL,
        json!({ "type": "file", "name": "a", "mimeType": "x", "sizeBytes": 0 }),
    )
    .await;
    run.request(
        "upload with a bad token",
        "POST",
        "/api/attachments/upload/abc.def",
        &[("content-length", "5".to_owned())],
        b"hello",
    )
    .await;
    run.request(
        "upload with no token",
        "POST",
        "/api/attachments/upload/",
        &[("content-length", "5".to_owned())],
        b"hello",
    )
    .await;
    run.request(
        "preflight",
        "OPTIONS",
        &png_url,
        &[
            ("origin", "http://x".to_owned()),
            ("access-control-request-method", "POST".to_owned()),
        ],
        &[],
    )
    .await;

    // Asset URLs.
    let png_id = uploads.ids["png"].clone();
    let asset = run
        .asset(
            "png",
            json!({ "_tag": "attachment", "attachmentId": png_id, "disposition": "inline" }),
        )
        .await
        .unwrap();
    run.request(
        "get png range",
        "GET",
        &asset,
        &[("range", "bytes=0-9".to_owned())],
        &[],
    )
    .await;
    run.request(
        "get png past its end",
        "GET",
        &asset,
        &[("range", "bytes=1000-".to_owned())],
        &[],
    )
    .await;
    run.request("head png", "HEAD", &asset, &[], &[]).await;
    run.request(
        "get png under another name",
        "GET",
        &format!("{}/other.png", asset.rsplit_once('/').unwrap().0),
        &[],
        &[],
    )
    .await;
    run.request(
        "get with a bad signature",
        "GET",
        &asset.replacen('.', ".A", 1),
        &[],
        &[],
    )
    .await;
    run.request("get with no name", "GET", "/api/assets/abc", &[], &[])
        .await;
    run.asset("png as a download", json!({ "_tag": "attachment", "attachmentId": png_id, "disposition": "attachment", "fileName": "Pixel (1).png" })).await;
    let notes_id = uploads.ids["notes"].clone();
    run.asset("notes", json!({ "_tag": "attachment", "attachmentId": notes_id, "disposition": "inline", "mimeType": "text/plain" })).await;
    run.asset(
        "notes named",
        json!({ "_tag": "attachment", "attachmentId": notes_id, "fileName": "보고서.txt" }),
    )
    .await;
    run.asset("svg", json!({ "_tag": "attachment", "attachmentId": uploads.ids["svg"], "disposition": "inline" })).await;
    run.asset("notebook", json!({ "_tag": "attachment", "attachmentId": uploads.ids["notebook"], "disposition": "inline" })).await;
    run.asset("missing attachment", json!({ "_tag": "attachment", "attachmentId": "pending-11111111-1111-4111-8111-111111111111" })).await;
    let media = root.join("main/screenshot.png");
    run.asset(
        "media",
        json!({ "_tag": "media-file", "threadId": "t-none", "path": media }),
    )
    .await;
    run.asset("media download", json!({ "_tag": "media-file", "threadId": "t-none", "path": media, "disposition": "attachment" })).await;
    run.asset(
        "media through a link",
        json!({ "_tag": "media-file", "threadId": "t-none", "path": root.join("main/link.png") }),
    )
    .await;
    run.asset(
        "media video",
        json!({ "_tag": "media-file", "threadId": "t-none", "path": root.join("main/clip.mp4") }),
    )
    .await;
    run.asset(
        "media text",
        json!({ "_tag": "media-file", "threadId": "t-none", "path": root.join("main/notes.txt") }),
    )
    .await;
    run.asset("media missing", json!({ "_tag": "media-file", "threadId": "t-none", "path": root.join("main/missing.png") })).await;
    run.asset("media database", json!({ "_tag": "media-file", "threadId": "t-none", "path": server.base.join("userdata/statev2.sqlite"), "disposition": "attachment" })).await;
    run.call(
        "asset url of an unknown kind",
        ASSET_URL,
        json!({ "resource": { "_tag": "bogus" } }),
    )
    .await;

    // A message with the uploads.
    run.call(
        "create thread",
        DISPATCH,
        create_thread("t-att", "multi-turn"),
    )
    .await;
    let sent: Vec<Value> = [
        ("png", json!({ "type": "image", "name": " pixel.png ", "mimeType": "IMAGE/PNG", "sizeBytes": png.len() })),
        ("notes", json!({ "type": "file", "name": "notes.txt", "mimeType": "Text/Plain", "sizeBytes": 5 })),
        ("svg", json!({ "type": "file", "name": "draw", "mimeType": "image/svg+xml", "sizeBytes": SVG.len() })),
        ("notebook", json!({ "type": "file", "name": "plan.ipynb", "mimeType": "application/x-ipynb+json", "sizeBytes": NOTEBOOK.len() })),
    ]
    .into_iter()
    .map(|(key, mut attachment)| {
        attachment["id"] = json!(uploads.ids[key]);
        attachment
    })
    .collect();
    let missing = json!([{ "type": "image", "id": "pending-11111111-1111-4111-8111-111111111111", "name": "gone.png", "mimeType": "image/png", "sizeBytes": 5 }]);
    run.call(
        "message with a missing upload",
        DISPATCH,
        message_with("t-att", "c-missing", missing),
    )
    .await;
    let mut wrong_size = sent[0].clone();
    wrong_size["sizeBytes"] = json!(1);
    run.call(
        "message with a wrong size",
        DISPATCH,
        message_with("t-att", "c-size", json!([wrong_size])),
    )
    .await;
    let mut wrong_type = sent[0].clone();
    wrong_type["mimeType"] = json!("image/jpeg");
    run.call(
        "message with a wrong type",
        DISPATCH,
        message_with("t-att", "c-type", json!([wrong_type])),
    )
    .await;
    run.call(
        "message with an upload twice",
        DISPATCH,
        message_with("t-att", "c-twice", json!([sent[0], sent[0]])),
    )
    .await;
    run.call(
        "message to a missing thread",
        DISPATCH,
        message_with("t-gone", "c-gone", json!([sent[0]])),
    )
    .await;
    run.call(
        "message with the uploads",
        DISPATCH,
        message_with("t-att", "c-att", json!(sent)),
    )
    .await;
    run.call(
        "the same message again",
        DISPATCH,
        message_with("t-att", "c-att", json!(sent)),
    )
    .await;
    quiet(&server.db, "t-att", 1).await;
    run.steps
        .push(("attachments folder".to_owned(), json!(folder(server))));
    let stored = stored_attachments(&server.db, "t-att");
    for (index, attachment) in stored.iter().enumerate() {
        run.asset(&format!("sent attachment {index}"), json!({ "_tag": "attachment", "attachmentId": attachment["id"], "disposition": "inline" })).await;
    }

    // The thread as a client reads it.
    let mut socket = open(&server.address).await;
    start_stream(&mut socket, 1, SUBSCRIBE, &json!({ "threadId": "t-att", "requestCompletionMarker": true, "acceptBoundedSnapshot": false })).await;
    let mut streamed = Streamed::default();
    collect(
        &mut socket,
        1,
        &mut streamed,
        |items| items.iter().any(|item| item["kind"] == "synchronized"),
        Duration::from_secs(5),
    )
    .await;
    drop(socket);

    // A fork shows the thread's files through its run, so deleting the thread keeps them; they
    // go with the fork, which is the last to show them.
    run.call(
        "fork the thread",
        DISPATCH,
        json!({
            "type": "thread.fork",
            "commandId": "c-fork",
            "createdBy": "user",
            "creationSource": "web",
            "sourceThreadId": "t-att",
            "targetThreadId": "t-att-fork",
            "sourcePoint": { "type": "latest_stable" },
        }),
    )
    .await;
    // Deleting the thread, whose session is live, keeps the files the fork shows.
    run.call(
        "delete the thread",
        DISPATCH,
        json!({ "type": "thread.delete", "commandId": "c-delete", "threadId": "t-att" }),
    )
    .await;
    quiet(&server.db, "t-att", 0).await;
    run.steps.push((
        "attachments folder after the delete".to_owned(),
        json!(folder(server)),
    ));
    run.call(
        "delete the fork",
        DISPATCH,
        json!({ "type": "thread.delete", "commandId": "c-delete-fork", "threadId": "t-att-fork" }),
    )
    .await;
    quiet(&server.db, "t-att-fork", 0).await;
    run.steps.push((
        "attachments folder after the fork's delete".to_owned(),
        json!(folder(server)),
    ));
    (run.steps, streamed.items)
}

/// The workspace the script reads media from.
fn workspace(root: &Path) {
    let main = root.join("main");
    std::fs::create_dir_all(&main).unwrap();
    std::fs::write(main.join("screenshot.png"), png()).unwrap();
    std::fs::write(main.join("clip.mp4"), b"\0\0\0\x18ftypmp42").unwrap();
    std::fs::write(main.join("notes.txt"), b"notes").unwrap();
    std::os::unix::fs::symlink(main.join("screenshot.png"), main.join("link.png")).unwrap();
}

async fn servers(
    checkout: &Path,
    node: &Path,
    scratch: &Path,
    root: &Path,
) -> (Upstream, Server, Arc<Own>, Server) {
    let userdata = scratch.join("upstream/userdata");
    std::fs::create_dir_all(&userdata).unwrap();
    std::fs::write(
        userdata.join("settings.json"),
        turn_settings(node, checkout).to_string(),
    )
    .unwrap();
    let upstream = start_upstream(checkout, node, scratch);
    let upstream_db = upstream.base_dir.join("userdata/statev2.sqlite");
    let upstream_address = format!(
        "ws://127.0.0.1:{}/ws?orchestrationProtocol=2#{}",
        upstream.port, upstream.token
    );
    let mut socket = open(&upstream_address).await;
    let project = json!({ "type": "project.create", "commandId": "s-p-main", "projectId": "p-main", "title": "Main", "workspaceRoot": root.join("main") });
    let exit = call(&mut socket, 1, "projects.mutate", &project).await;
    assert_eq!(exit["_tag"], "Success", "{exit}");
    drop(socket);
    tokio::time::sleep(Duration::from_secs(1)).await;

    let own_base = scratch.join("own");
    harness::copy_database(&upstream_db, &own_base.join("userdata"));
    std::fs::write(
        own_base.join("userdata/settings.json"),
        settings_text(&upstream.base_dir).unwrap(),
    )
    .unwrap();
    let (own, own_address) = start_own(&own_base).await;
    own.attach_bridge(bridge_command(node, checkout, scratch));
    let own_port: u16 = own_address
        .split(':')
        .nth(2)
        .unwrap()
        .split('/')
        .next()
        .unwrap()
        .parse()
        .unwrap();
    let upstream_server = Server {
        address: upstream_address,
        port: upstream.port,
        base: upstream.base_dir.clone(),
        db: upstream_db,
    };
    let own_server = Server {
        address: own_address,
        port: own_port,
        base: own_base,
        db: own.db.path().to_owned(),
    };
    (upstream, upstream_server, own, own_server)
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs an installed upstream checkout and Node; see the file's comment"]
async fn differential() {
    let checkout = PathBuf::from(std::env::var("TERN_UPSTREAM_DIR").expect("TERN_UPSTREAM_DIR"));
    let node = PathBuf::from(std::env::var("TERN_NODE").expect("TERN_NODE"));
    let scratch = scratch_dir();
    let root = scratch.join("workspace");
    workspace(&root);
    let (upstream, upstream_server, _own, own_server) =
        servers(&checkout, &node, &scratch, &root).await;

    let (upstream_steps, upstream_items) = script(&upstream_server, &root).await;
    let (own_steps, own_items) = script(&own_server, &root).await;

    let mut differences = Vec::new();
    let mut lines = (Vec::new(), Vec::new());
    for ((step, upstream_value), (_, own_value)) in upstream_steps.iter().zip(&own_steps) {
        let left = comparable(upstream_value, &upstream_server, &root);
        let right = comparable(own_value, &own_server, &root);
        lines.0.push(format!("{step}: {left}"));
        lines.1.push(format!("{step}: {right}"));
        if left != right {
            differences.push(format!(
                "{step}:\n    upstream {left}\n    own mode {right}"
            ));
        }
    }
    std::fs::write(scratch.join("steps.upstream.txt"), lines.0.join("\n")).unwrap();
    std::fs::write(scratch.join("steps.own.txt"), lines.1.join("\n")).unwrap();
    assert_eq!(upstream_steps.len(), own_steps.len());

    let stream = |items: &[Value], server: &Server| -> Vec<String> {
        items
            .iter()
            .map(|item| comparable(item, server, &root))
            .collect()
    };
    let (upstream_stream, own_stream) = (
        stream(&upstream_items, &upstream_server),
        stream(&own_items, &own_server),
    );
    std::fs::write(
        scratch.join("stream.upstream.jsonl"),
        upstream_stream.join("\n"),
    )
    .unwrap();
    std::fs::write(scratch.join("stream.own.jsonl"), own_stream.join("\n")).unwrap();
    if upstream_stream != own_stream {
        let at = upstream_stream
            .iter()
            .zip(&own_stream)
            .position(|(left, right)| left != right)
            .unwrap_or(upstream_stream.len().min(own_stream.len()));
        differences.push(format!(
            "the stream differs at item {at} of {} and {}",
            upstream_stream.len(),
            own_stream.len()
        ));
    }

    let comparable_dump = |server: &Server| -> BTreeMap<String, Vec<String>> {
        dump(&server.db, &root, None)
            .into_iter()
            .map(|(table, rows)| {
                let mut rows: Vec<String> = rows
                    .iter()
                    .filter(|row| !row.contains(r#""projection_name":"event-log-prune-mark""#))
                    .map(|row| row.replace(&*server.base.to_string_lossy(), "/B"))
                    .collect();
                rows.sort();
                (table, rows)
            })
            .collect()
    };
    differences.extend(table_differences(
        &comparable_dump(&upstream_server),
        &comparable_dump(&own_server),
    ));

    eprintln!(
        "{} steps, {} stream items, {} differences",
        upstream_steps.len(),
        upstream_stream.len(),
        differences.len()
    );
    for difference in &differences {
        eprintln!("  {difference}");
    }
    drop(upstream);
    assert!(differences.is_empty(), "{} differences", differences.len());
}

// ---- Measuring ----

fn median(mut values: Vec<f64>) -> f64 {
    values.sort_by(f64::total_cmp);
    values[values.len() / 2]
}

async fn measure_server(label: &str, server: &Server) {
    let mut socket = open(&server.address).await;
    let png = png();
    let mut id = 9000;
    let (mut url_ms, mut upload_ms, mut asset_ms, mut fetch_ms) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let mut last = String::new();
    for round in 0..33 {
        id += 1;
        let started = Instant::now();
        let exit = call(&mut socket, id, UPLOAD_URL, &json!({ "type": "image", "name": "pixel.png", "mimeType": "image/png", "sizeBytes": png.len() })).await;
        let url_time = started.elapsed().as_secs_f64() * 1000.0;
        let url = exit["value"]["relativeUrl"].as_str().unwrap().to_owned();
        let started = Instant::now();
        let reply = http(
            server.port,
            "POST",
            &url,
            &[("content-length", png.len().to_string())],
            &png,
        )
        .await;
        let upload_time = started.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(reply.status, 204);
        last = exit["value"]["attachmentId"].as_str().unwrap().to_owned();
        id += 1;
        let started = Instant::now();
        let exit = call(&mut socket, id, ASSET_URL, &json!({ "resource": { "_tag": "attachment", "attachmentId": last, "disposition": "inline" } })).await;
        let asset_time = started.elapsed().as_secs_f64() * 1000.0;
        let asset = exit["value"]["relativeUrl"].as_str().unwrap().to_owned();
        let started = Instant::now();
        let reply = http(server.port, "GET", &asset, &[], &[]).await;
        let fetch_time = started.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(reply.status, 200);
        // The first three warm up.
        if round >= 3 {
            url_ms.push(url_time);
            upload_ms.push(upload_time);
            asset_ms.push(asset_time);
            fetch_ms.push(fetch_time);
        }
    }
    eprintln!(
        "{label}: upload URL {:.2} ms, upload {:.2} ms, asset URL {:.2} ms, fetch {:.2} ms (medians of {})",
        median(url_ms.clone()),
        median(upload_ms),
        median(asset_ms),
        median(fetch_ms),
        url_ms.len()
    );
    // Turns with an image, one at a time, after one to warm up.
    let mut turn_ms = Vec::new();
    for round in 0..6 {
        let thread = format!("m-img-{round}");
        id += 1;
        call(
            &mut socket,
            id,
            DISPATCH,
            &create_thread(&thread, "multi-turn"),
        )
        .await;
        id += 1;
        let exit = call(&mut socket, id, UPLOAD_URL, &json!({ "type": "image", "name": "pixel.png", "mimeType": "image/png", "sizeBytes": png.len() })).await;
        let url = exit["value"]["relativeUrl"].as_str().unwrap().to_owned();
        http(
            server.port,
            "POST",
            &url,
            &[("content-length", png.len().to_string())],
            &png,
        )
        .await;
        let attachment = json!([{ "type": "image", "id": exit["value"]["attachmentId"], "name": "pixel.png", "mimeType": "image/png", "sizeBytes": png.len() }]);
        id += 1;
        let started = Instant::now();
        let answer = call(
            &mut socket,
            id,
            DISPATCH,
            &message_with(&thread, &format!("c-{thread}"), attachment),
        )
        .await;
        let accepted = started.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(answer["_tag"], "Success", "{answer}");
        quiet(&server.db, &thread, 1).await;
        let ended = started.elapsed().as_secs_f64() * 1000.0;
        if round > 0 {
            turn_ms.push((accepted, ended));
        }
    }
    eprintln!(
        "{label}: a message with an image: accepted in {:.1} ms, turn settled in {:.0} ms (medians of {})",
        median(turn_ms.iter().map(|(accepted, _)| *accepted).collect()),
        median(turn_ms.iter().map(|(_, ended)| *ended).collect()),
        turn_ms.len()
    );
    let _ = last;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs an installed upstream checkout and Node; see the file's comment"]
async fn measure() {
    let checkout = PathBuf::from(std::env::var("TERN_UPSTREAM_DIR").expect("TERN_UPSTREAM_DIR"));
    let node = PathBuf::from(std::env::var("TERN_NODE").expect("TERN_NODE"));
    let scratch = scratch_dir();
    let root = scratch.join("workspace");
    workspace(&root);
    let (upstream, upstream_server, _own, own_server) =
        servers(&checkout, &node, &scratch, &root).await;
    measure_server("upstream", &upstream_server).await;
    measure_server("own mode", &own_server).await;
    eprintln!("resident memory: upstream {} KB", rss_kb(upstream.pid()));
    drop(upstream);
}
