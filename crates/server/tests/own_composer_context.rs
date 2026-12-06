//! Own mode's messages with composer context against upstream's: the records behind a message's
//! `t3-context://v1/…` links (an image's and a file's chip on uploads it claims, a thread link,
//! a mention, a skill, a terminal excerpt, and records the schema drops) on a message that
//! starts a turn, on a launch's first message, and on a queued message that is edited with new
//! context and then started. Each step's answer, every table, and the prompts the agent received
//! are compared.
//!
//! The agent is `fixtures/fake-claude-agent-acp.mjs`, which logs each prompt in its home. The
//! queued message waits behind a turn held open (HOLD-SUBAGENT) until the thread is stopped.
//! Where a session's status (`provider-session.updated`) lands among Stop's events depends on
//! timing, in upstream as in own mode (`own_subagents`), so the event log is compared with those
//! events numbered apart.
//!
//! ```sh
//! TERN_UPSTREAM_DIR=<installed checkout> TERN_NODE=<node 26.13.1> \
//! TERN_HARNESS_DIR=<scratch dir> T3CODE_PROVIDER_COMMIT_BATCHING=false \
//!   cargo test -p tern-server --test own_composer_context -- --ignored differential --nocapture
//! ```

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

use harness::*;

const DISPATCH: &str = "orchestration.dispatchCommand";
const LAUNCH: &str = "orchestration.launchThread";
const UPLOAD_URL: &str = "attachments.createUploadUrl";
const INSTANCE: &str = "claudeFake";
const AGENT: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/fake-claude-agent-acp.mjs"
);
const PROJECTS: &[&str] = &["ctx", "launch", "queue"];

/// Values that differ between two runs of one turn: how long a step took.
static DURATION: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| regex::Regex::new(r#"(\\?"durationMs\\?":)\d+"#).unwrap());

/// One server the script runs against.
struct Server {
    address: String,
    port: u16,
    base: PathBuf,
    db: PathBuf,
    /// Where its agent logs what it received.
    agent_home: PathBuf,
}

fn query(db: &Path, sql: &str) -> i64 {
    Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        .and_then(|connection| connection.query_row(sql, [], |row| row.get(0)))
        .unwrap_or(0)
}

async fn until(db: &Path, what: &str, sql: &str) {
    let started = Instant::now();
    while query(db, sql) == 0 {
        assert!(
            started.elapsed() < Duration::from_secs(120),
            "never had {what}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Waits until no run is under way and no effect is left.
async fn quiet(db: &Path) {
    let started = Instant::now();
    let mut calm = 0;
    while calm < 5 {
        let busy = query(
            db,
            "SELECT (SELECT COUNT(*) FROM orchestration_v2_projection_runs \
               WHERE status IN ('preparing', 'starting', 'running', 'waiting')) \
             + (SELECT COUNT(*) FROM orchestration_v2_effect_outbox WHERE status IN ('pending', 'running'))",
        );
        calm = if busy == 0 { calm + 1 } else { 0 };
        assert!(
            started.elapsed() < Duration::from_secs(300),
            "the threads did not settle"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// Waits until no event was written for a second and a half.
async fn calm(db: &Path) {
    let mut last = -1;
    let mut since = Instant::now();
    loop {
        let sequence = query(
            db,
            "SELECT COALESCE(MAX(sequence), 0) FROM orchestration_events",
        );
        if sequence != last {
            last = sequence;
            since = Instant::now();
        } else if since.elapsed() > Duration::from_millis(1500) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// A PNG of two rows of three red pixels, as `own_attachments` sends.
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

/// Sends one request on its own connection and returns the status.
async fn post(port: u16, path: &str, body: &[u8]) -> u16 {
    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .unwrap();
    let head = format!(
        "POST {path} HTTP/1.1\r\nhost: 127.0.0.1:{port}\r\nconnection: close\r\ncontent-length: {}\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes()).await.unwrap();
    stream.write_all(body).await.unwrap();
    let mut raw = Vec::new();
    tokio::time::timeout(Duration::from_secs(30), stream.read_to_end(&mut raw))
        .await
        .expect("an answer in time")
        .unwrap();
    String::from_utf8_lossy(&raw)
        .split(' ')
        .nth(1)
        .and_then(|status| status.parse().ok())
        .unwrap_or(0)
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
        self.steps.push((step.to_owned(), exit.clone()));
        exit
    }

    /// Uploads `bytes` and returns the attachment a message sends for it.
    async fn upload(&mut self, attachment: Value, bytes: &[u8]) -> Value {
        let exit = self
            .call("upload url", UPLOAD_URL, attachment.clone())
            .await;
        let url = exit["value"]["relativeUrl"].as_str().unwrap().to_owned();
        assert_eq!(post(self.server.port, &url, bytes).await, 204, "{url}");
        let mut sent = attachment;
        sent["id"] = exit["value"]["attachmentId"].clone();
        sent
    }
}

fn image_record(context_id: &str, attachment: &Value) -> Value {
    json!({
        "version": 1,
        "contextId": context_id,
        "label": "pixel.png",
        "kind": "image",
        "attachmentId": attachment["id"],
        "name": attachment["name"],
        "mimeType": attachment["mimeType"],
        "sizeBytes": attachment["sizeBytes"],
    })
}

fn file_record(context_id: &str, attachment: &Value) -> Value {
    json!({
        // An untrimmed name and a key the schema does not know.
        "kind": "file",
        "extra": true,
        "name": format!(" {} ", attachment["name"].as_str().unwrap()),
        "attachmentId": attachment["id"],
        "mimeType": attachment["mimeType"],
        "sizeBytes": attachment["sizeBytes"],
        "contextId": context_id,
        "label": "notes.txt",
        "version": 1,
    })
}

/// Records with no attachment: a thread, a mention, a skill and a terminal excerpt, and two the
/// schema drops.
fn other_records() -> Vec<Value> {
    vec![
        json!({ "version": 1, "contextId": "thread_t-other", "label": "Earlier work", "kind": "thread", "environmentId": "env-local", "threadId": "t-other", "title": "Earlier work" }),
        json!({ "version": 1, "contextId": "mention_1", "label": "src/main.rs", "kind": "mention", "path": "src/main.rs" }),
        json!({ "version": 1, "contextId": "skill_1", "label": "deploy", "kind": "skill", "name": "deploy" }),
        json!({ "version": 1, "contextId": "term_1", "label": "zsh", "kind": "terminal", "terminalId": "t", "terminalLabel": "zsh", "lineStart": 4, "lineEnd": 5, "text": "$ cargo test\nok" }),
        json!({ "version": 2, "contextId": "later", "label": "x", "kind": "skill", "name": "x" }),
        json!({ "version": 1, "contextId": "m_empty", "label": "x", "kind": "mention", "path": "" }),
    ]
}

const TEXT: &str = "Look at ![pixel.png](t3-context://v1/image/img_1) and [notes.txt](t3-context://v1/file/file_1), as in [Earlier work](t3-context://v1/thread/thread_t-other). Read [src/main.rs](t3-context://v1/mention/mention_1) with [deploy](t3-context://v1/skill/skill_1) after [zsh](t3-context://v1/terminal/term_1); [gone](t3-context://v1/file/missing_1).\n\n```\n[kept](t3-context://v1/file/file_1)\n```";

fn message(thread: &str, id: &str, text: &str, attachments: Value, context: Value) -> Value {
    json!({
        "type": "message.dispatch",
        "commandId": format!("c-{id}"),
        "threadId": thread,
        "messageId": format!("m-{id}"),
        "text": text,
        "context": context,
        "attachments": attachments,
        "createdBy": "user",
        "creationSource": "web",
        "dispatchMode": { "type": "start_immediately" },
        "deliveryIntent": "auto",
    })
}

fn create_thread(thread: &str, project: &str) -> Value {
    json!({
        "type": "thread.create",
        "commandId": format!("s-{thread}"),
        "threadId": thread,
        "projectId": format!("p-{project}"),
        "title": format!("Thread {thread}"),
        "createdBy": "user",
        "creationSource": "web",
        "modelSelection": { "instanceId": INSTANCE, "model": "default" },
        "runtimeMode": "full-access",
        "interactionMode": "default",
        "branch": null,
        "worktreePath": null,
    })
}

/// The id of the attachment a thread's stored message carries.
fn stored_attachment(db: &Path, message_id: &str) -> Value {
    let payload: String = Connection::open_with_flags(
        db,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap()
    .query_row(
        "SELECT payload_json FROM orchestration_v2_projection_messages WHERE message_id = ?1",
        [message_id],
        |row| row.get(0),
    )
    .unwrap();
    serde_json::from_str::<Value>(&payload).unwrap()["attachments"][0].clone()
}

async fn script(server: &Server) -> Vec<(String, Value)> {
    let socket = open(&server.address).await;
    let mut run = Run {
        server,
        socket,
        id: 100,
        steps: Vec::new(),
    };
    let png = png();
    let image = json!({ "type": "image", "name": "pixel.png", "mimeType": "image/png", "sizeBytes": png.len() });
    let file =
        json!({ "type": "file", "name": "notes.txt", "mimeType": "text/plain", "sizeBytes": 5 });

    // A message that starts a turn.
    run.call("create t-ctx", DISPATCH, create_thread("t-ctx", "ctx"))
        .await;
    let sent = vec![
        run.upload(image.clone(), &png).await,
        run.upload(file.clone(), b"notes").await,
    ];
    let mut records = vec![
        image_record("img_1", &sent[0]),
        file_record("file_1", &sent[1]),
    ];
    records.extend(other_records());
    run.call(
        "message with context",
        DISPATCH,
        message(
            "t-ctx",
            "ctx-1",
            TEXT,
            json!(sent),
            json!({ "version": 1, "records": records }),
        ),
    )
    .await;
    quiet(&server.db).await;
    // A context the schema refuses: two records share an id.
    let twice = image_record("img_1", &sent[0]);
    run.call(
        "message with records sharing an id",
        DISPATCH,
        message(
            "t-ctx",
            "ctx-2",
            "Again",
            json!([]),
            json!({ "version": 1, "records": [twice, twice] }),
        ),
    )
    .await;

    // A launch's first message.
    let first = run.upload(image.clone(), &png).await;
    run.call(
        "launch with context",
        LAUNCH,
        json!({
            "commandId": "l-launch",
            "threadId": "t-launch",
            "projectId": "p-launch",
            "title": "Launch t-launch",
            "generateTitle": false,
            "modelSelection": { "instanceId": INSTANCE, "model": "default" },
            "runtimeMode": "full-access",
            "interactionMode": "default",
            "workspaceStrategy": { "type": "root" },
            "initialMessage": {
                "messageId": "m-launch",
                "text": "Start from ![pixel.png](t3-context://v1/image/img_1) and [Earlier work](t3-context://v1/thread/thread_t-other)",
                "context": { "version": 1, "records": [image_record("img_1", &first), other_records()[0].clone()] },
                "attachments": [first],
            },
        }),
    )
    .await;
    quiet(&server.db).await;

    // A queued message, edited with new context, then started.
    run.call(
        "create t-queue",
        DISPATCH,
        create_thread("t-queue", "queue"),
    )
    .await;
    run.call(
        "message held open",
        DISPATCH,
        message(
            "t-queue",
            "queue-1",
            "Survey HOLD-SUBAGENT",
            json!([]),
            json!({ "version": 1, "records": [] }),
        ),
    )
    .await;
    until(
        &server.db,
        "a running subagent",
        "SELECT COUNT(*) FROM orchestration_v2_projection_turn_items \
         WHERE thread_id = 't-queue' AND type = 'subagent' AND status = 'running'",
    )
    .await;
    // The held turn's frames end before the queue changes, so the events land in one order.
    calm(&server.db).await;
    let queued = run.upload(image.clone(), &png).await;
    let mut command = message(
        "t-queue",
        "queue-2",
        "Then ![pixel.png](t3-context://v1/image/img_q)",
        json!([queued]),
        json!({ "version": 1, "records": [image_record("img_q", &queued)] }),
    );
    command["dispatchMode"] = json!({ "type": "queue_after_active" });
    run.call("queued message with context", DISPATCH, command)
        .await;
    let stored = stored_attachment(&server.db, "m-queue-2");
    let run_id: String =
        Connection::open_with_flags(&server.db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap()
            .query_row(
                "SELECT run_id FROM orchestration_v2_projection_runs \
             WHERE thread_id = 't-queue' AND status = 'queued'",
                [],
                |row| row.get(0),
            )
            .unwrap();
    run.call(
        "edit the queued message",
        DISPATCH,
        json!({
            "type": "queued-run.edit",
            "commandId": "c-edit",
            "threadId": "t-queue",
            "runId": run_id,
            "text": "Instead ![pixel.png](t3-context://v1/image/img_e) and [deploy](t3-context://v1/skill/skill_1)",
            "context": { "version": 1, "records": [image_record("img_e", &stored), other_records()[2].clone()] },
        }),
    )
    .await;
    run.call(
        "stop the held turn",
        DISPATCH,
        json!({ "type": "thread.stop", "commandId": "c-stop", "threadId": "t-queue" }),
    )
    .await;
    quiet(&server.db).await;
    if query(
        &server.db,
        "SELECT COUNT(*) FROM orchestration_v2_projection_runs \
         WHERE thread_id = 't-queue' AND status = 'queued'",
    ) > 0
    {
        run.call(
            "start the queued message",
            DISPATCH,
            json!({ "type": "queued-run.start", "commandId": "c-start", "threadId": "t-queue", "runId": run_id }),
        )
        .await;
        quiet(&server.db).await;
    }
    run.steps
}

/// The prompts the fake agent received, in the order it received them per log: each prompt's
/// blocks with an image's bytes reduced to their length.
fn prompts(home: &Path) -> Vec<Value> {
    let mut logs: Vec<PathBuf> = std::fs::read_dir(home)
        .map(|entries| entries.flatten().map(|entry| entry.path()).collect())
        .unwrap_or_default();
    logs.retain(|path| {
        path.file_name()
            .is_some_and(|name| name.to_string_lossy().starts_with("fake-claude-agent-acp-"))
    });
    let mut found = Vec::new();
    for log in logs {
        for line in std::fs::read_to_string(&log).unwrap().lines() {
            let Some(frame) = line.strip_prefix("< ") else {
                continue;
            };
            let Ok(frame) = serde_json::from_str::<Value>(frame) else {
                continue;
            };
            if frame["method"] != "session/prompt" {
                continue;
            }
            let blocks: Vec<Value> = frame["params"]["prompt"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|block| {
                    let mut block = block.clone();
                    if let Some(data) = block.get("data").and_then(Value::as_str) {
                        block["data"] = json!(format!("<{} chars>", data.len()));
                    }
                    block
                })
                .collect();
            found.push(json!({ "session": frame["params"]["sessionId"], "prompt": blocks }));
        }
    }
    found.sort_by_key(Value::to_string);
    found
}

/// The fake agent's command, named as Claude Agent's ACP server is.
fn agent_command(scratch: &Path, node: &Path) -> PathBuf {
    let bin = scratch.join("agent-bin");
    std::fs::create_dir_all(&bin).unwrap();
    let command = bin.join("claude-agent-acp");
    std::fs::write(
        &command,
        format!(
            "#!/bin/sh\nexec '{}' '{}' \"$@\"\n",
            node.display(),
            Path::new(AGENT).display()
        ),
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&command, std::fs::Permissions::from_mode(0o755)).unwrap();
    command
}

/// The bridge own mode runs: from source, with its own home and only Node and the system tools
/// on its path, as the scratch upstream runs its providers.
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

async fn servers(
    checkout: &Path,
    node: &Path,
    scratch: &Path,
    root: &Path,
) -> (Upstream, Server, Arc<Own>, Server) {
    let userdata = scratch.join("upstream/userdata");
    std::fs::create_dir_all(&userdata).unwrap();
    let settings = json!({
        "responseStreamingMode": "turn",
        "providerInstances": {
            INSTANCE: {
                "displayName": "Claude (fake)",
                "driver": "acpRegistry",
                "config": { "source": "local", "commandPath": agent_command(scratch, node), "commandArgs": [] },
            },
        },
    });
    std::fs::write(userdata.join("settings.json"), settings.to_string()).unwrap();
    let upstream = start_upstream(checkout, node, scratch);
    let upstream_db = upstream.base_dir.join("userdata/statev2.sqlite");
    let upstream_address = format!(
        "ws://127.0.0.1:{}/ws?orchestrationProtocol=2#{}",
        upstream.port, upstream.token
    );
    let mut socket = open(&upstream_address).await;
    for (index, project) in PROJECTS.iter().enumerate() {
        let folder = root.join(project);
        std::fs::create_dir_all(&folder).unwrap();
        let input = json!({ "type": "project.create", "commandId": format!("s-p-{project}"), "projectId": format!("p-{project}"), "title": project, "workspaceRoot": folder });
        let exit = call(&mut socket, index as u64 + 1, "projects.mutate", &input).await;
        assert_eq!(exit["_tag"], "Success", "{exit}");
    }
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
        agent_home: scratch.join("upstream-home"),
    };
    let own_server = Server {
        address: own_address,
        port: own_port,
        base: own_base,
        db: own.db.path().to_owned(),
        agent_home: scratch.join("bridge-home"),
    };
    (upstream, upstream_server, own, own_server)
}

/// The event log with each session status's sequence and stream version taken out, and the
/// other events numbered as if those were not there.
fn status_apart(rows: Vec<String>) -> Vec<String> {
    let mut events: Vec<Value> = rows
        .iter()
        .map(|row| serde_json::from_str(row).unwrap())
        .collect();
    events.sort_by_key(|event| event["sequence"].as_i64());
    let mut sequence = 0;
    let mut versions: BTreeMap<String, i64> = BTreeMap::new();
    for event in &mut events {
        if event["event_type"] == "provider-session.updated" {
            event["sequence"] = Value::Null;
            event["stream_version"] = Value::Null;
            continue;
        }
        sequence += 1;
        event["sequence"] = json!(sequence);
        let version = versions
            .entry(event["stream_id"].as_str().unwrap_or_default().to_owned())
            .or_default();
        *version += 1;
        event["stream_version"] = json!(*version);
    }
    events.iter().map(Value::to_string).collect()
}

/// An answer as both servers would give it: a signed URL's token and a defect's wording, which
/// spells out the schema upstream's and names the method own mode's, taken out.
fn comparable_answer(value: &Value, server: &Server, root: &Path) -> String {
    fn walk(value: &Value) -> Value {
        match value {
            Value::Object(object) => Value::Object(
                object
                    .iter()
                    .map(|(key, value)| {
                        let value = match (key.as_str(), value) {
                            ("relativeUrl", Value::String(_)) => json!("<signed url>"),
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
    comparable(&walk(value).to_string(), server, root)
}

/// A value or a row as both servers would write it: base folders, the workspace, times, uuids
/// and durations taken out.
fn comparable(text: &str, server: &Server, root: &Path) -> String {
    let text = text.replace(&*server.base.to_string_lossy(), "/B");
    DURATION
        .replace_all(&normalize(&text, root), "${1}<ms>")
        .into_owned()
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs an installed upstream checkout and Node; see the file's comment"]
async fn differential() {
    let checkout = PathBuf::from(std::env::var("TERN_UPSTREAM_DIR").expect("TERN_UPSTREAM_DIR"));
    let node = PathBuf::from(std::env::var("TERN_NODE").expect("TERN_NODE"));
    let scratch = scratch_dir();
    let root = scratch.join("workspace");
    let (upstream, upstream_server, _own, own_server) =
        servers(&checkout, &node, &scratch, &root).await;

    let upstream_steps = script(&upstream_server).await;
    let own_steps = script(&own_server).await;

    let mut differences = Vec::new();
    assert_eq!(
        upstream_steps
            .iter()
            .map(|(step, _)| step)
            .collect::<Vec<_>>(),
        own_steps.iter().map(|(step, _)| step).collect::<Vec<_>>(),
    );
    for ((step, upstream_value), (_, own_value)) in upstream_steps.iter().zip(&own_steps) {
        let left = comparable_answer(upstream_value, &upstream_server, &root);
        let right = comparable_answer(own_value, &own_server, &root);
        eprintln!("{step}: {left}");
        if left != right {
            differences.push(format!(
                "{step}:\n    upstream {left}\n    own mode {right}"
            ));
        }
    }

    let comparable_dump = |server: &Server| -> BTreeMap<String, Vec<String>> {
        dump(&server.db, &root, None)
            .into_iter()
            .map(|(table, rows)| {
                let rows = if table == "orchestration_events" {
                    status_apart(rows)
                } else {
                    rows
                };
                let mut rows: Vec<String> = rows
                    .iter()
                    .filter(|row| !row.contains(r#""projection_name":"event-log-prune-mark""#))
                    .map(|row| comparable(row, server, &root))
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

    let upstream_prompts: Vec<String> = prompts(&upstream_server.agent_home)
        .iter()
        .map(|prompt| comparable(&prompt.to_string(), &upstream_server, &root))
        .collect();
    let own_prompts: Vec<String> = prompts(&own_server.agent_home)
        .iter()
        .map(|prompt| comparable(&prompt.to_string(), &own_server, &root))
        .collect();
    for prompt in &upstream_prompts {
        eprintln!("prompt: {prompt}");
    }
    assert!(
        upstream_prompts
            .iter()
            .any(|prompt| prompt.contains("<t3_context version=")),
        "a prompt carried the context"
    );
    if upstream_prompts != own_prompts {
        differences.push(format!(
            "prompts: upstream sent {upstream_prompts:#?}, own mode {own_prompts:#?}"
        ));
    }

    eprintln!(
        "{} steps, {} prompts, {} differences",
        upstream_steps.len(),
        upstream_prompts.len(),
        differences.len()
    );
    for difference in &differences {
        eprintln!("  {difference}");
    }
    drop(upstream);
    assert!(differences.is_empty(), "{} differences", differences.len());
}
