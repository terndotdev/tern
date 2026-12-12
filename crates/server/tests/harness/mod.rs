//! What the own-mode differential tests share: a scratch upstream server,
//! own mode on a copy of its database, a socket to either, and table dumps
//! to compare (`docs/server-orchestration.md`, "Phase 2").

#![allow(dead_code)]

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::TcpStream as StdTcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

pub mod fake_provider;
pub mod replay;

use futures_util::{SinkExt, StreamExt};
use regex::Regex;
use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};
use tern_server::orchestration::identity::Tools;
use tern_server::own::{self, Own};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

/// The workspace root as fixtures name it.
pub const ROOT: &str = "/W";
/// Tables upstream writes on its own while it runs, which no command here
/// touches: sessions and pairing links for its clients.
pub const RUNTIME_TABLES: &[&str] = &["auth_sessions", "auth_pairing_links"];

pub type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// Git in a scratch repository, bounded so a stalled process fails the harness instead of
/// hanging it.
pub fn git(dir: &Path, args: &[&str]) {
    let mut child = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "user.name=tern",
            "-c",
            "user.email=tern@example.invalid",
        ])
        .args(["-c", "init.defaultBranch=main"])
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("git runs");
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    let status = loop {
        if let Some(status) = child.try_wait().expect("git is waited on") {
            break status;
        }
        if std::time::Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("git {args:?} in {} took over 60 seconds", dir.display());
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    assert!(status.success(), "git {args:?} in {}", dir.display());
}

/// The login shell a scratch server's terminals and `PATH` probe run: the Mac's zsh, or bash
/// where there is none, as on CI's Linux runners, where a missing shell leaves a terminal to
/// upstream's fallback and its first output to timing.
pub fn login_shell() -> &'static str {
    if Path::new("/bin/zsh").exists() {
        "/bin/zsh"
    } else {
        "/bin/bash"
    }
}

pub fn repository(path: &Path) {
    std::fs::create_dir_all(path).unwrap();
    git(path, &["init", "-q"]);
}

pub async fn connect(address: &str, token: &str) -> Socket {
    let mut request = address.into_client_request().unwrap();
    request
        .headers_mut()
        .insert("authorization", format!("Bearer {token}").parse().unwrap());
    tokio_tungstenite::connect_async(request).await.unwrap().0
}

/// Sends one request and returns its exit, answering pings meanwhile.
pub async fn call(socket: &mut Socket, id: u64, method: &str, payload: &Value) -> Value {
    answer(socket, id, method, payload, None).await
}

/// Sends one request on a socket that also carries stream `stream`, and returns its exit. What
/// the stream sends meanwhile goes to `streamed` and is acknowledged: a stream sends its next
/// chunk only once the last is, so one left unanswered would stop it.
pub async fn call_beside(
    socket: &mut Socket,
    id: u64,
    method: &str,
    payload: &Value,
    stream: u64,
    streamed: &mut Streamed,
) -> Value {
    answer(socket, id, method, payload, Some((stream, streamed))).await
}

async fn answer(
    socket: &mut Socket,
    id: u64,
    method: &str,
    payload: &Value,
    mut stream: Option<(u64, &mut Streamed)>,
) -> Value {
    let request = json!({ "_tag": "Request", "id": id.to_string(), "tag": method, "payload": payload, "headers": [] });
    socket
        .send(Message::text(request.to_string()))
        .await
        .unwrap();
    let key = id.to_string();
    let stream_key = stream.as_ref().map(|(id, _)| id.to_string());
    loop {
        let message = tokio::time::timeout(Duration::from_secs(60), socket.next())
            .await
            .expect("an answer in time")
            .expect("the socket is open")
            .unwrap();
        let Message::Text(text) = message else {
            continue;
        };
        let value: Value = serde_json::from_str(&text).unwrap();
        for message in value.as_array().cloned().unwrap_or_else(|| vec![value]) {
            let of_stream = stream_key
                .as_deref()
                .is_some_and(|stream_key| message["requestId"] == stream_key);
            match message["_tag"].as_str() {
                Some("Ping") => {
                    socket
                        .send(Message::text(r#"{"_tag":"Pong"}"#))
                        .await
                        .unwrap();
                }
                Some("Exit") if message["requestId"] == key.as_str() => {
                    return message["exit"].clone();
                }
                Some("Chunk") if of_stream => {
                    let (stream, streamed) = stream.as_mut().unwrap();
                    streamed
                        .items
                        .extend(message["values"].as_array().cloned().unwrap_or_default());
                    let ack = json!({ "_tag": "Ack", "requestId": stream.to_string() });
                    socket.send(Message::text(ack.to_string())).await.unwrap();
                }
                Some("Exit") if of_stream => {
                    stream.as_mut().unwrap().1.exit = Some(message["exit"].clone());
                }
                _ => {}
            }
        }
    }
}

/// Copies a scratch upstream's database into `state_dir` as own mode's `statev2.sqlite`, in one
/// consistent read (`VACUUM INTO`), and checks it is at tern's baseline.
pub fn copy_database(source: &Path, state_dir: &Path) {
    std::fs::create_dir_all(state_dir).unwrap();
    let destination = state_dir.join(own::db::FILE_NAME);
    assert!(!destination.exists(), "{} exists", destination.display());
    let connection = Connection::open_with_flags(
        source,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .unwrap();
    connection
        .set_db_config(
            rusqlite::config::DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE,
            true,
        )
        .unwrap();
    connection
        .execute("VACUUM INTO ?1", [destination.to_string_lossy()])
        .unwrap();
    drop(connection);
    let copy = Connection::open(&destination).unwrap();
    assert_eq!(
        tern_server::store::baseline::check(&copy).unwrap(),
        Ok(()),
        "the scratch upstream's database is at tern's baseline"
    );
}

pub async fn start_own(base_dir: &Path) -> (Arc<Own>, String) {
    start_own_with(base_dir, Tools::system()).await
}

/// Git and ssh as a server started with `home` runs them, without the developer's own config.
pub fn scratch_tools(home: &Path) -> Tools {
    let mut tools = Tools::system();
    tools.env = vec![
        ("HOME".into(), Some(home.into())),
        ("XDG_CONFIG_HOME".into(), None),
    ];
    tools
}

pub fn fake_github_client(
    home: &Path,
    tls: &Path,
    path: &str,
    proxy_port: u16,
) -> tern_server::own::source_control::github::Client {
    use hyper_util::client::proxy::matcher::Matcher;
    use tern_server::own::source_control::github::{Client, Credentials, Http, load_roots};

    let credentials = Credentials::new(
        [("PATH".into(), path.into()), ("HOME".into(), home.into())],
        Some(home.to_path_buf()),
    );
    let proxy = Matcher::builder()
        .https(format!("http://127.0.0.1:{proxy_port}"))
        .build();
    let roots = load_roots(Some(&tls.join("ca.pem"))).unwrap();
    Client::new(Http::new(roots, proxy), credentials)
}

/// Own mode whose repository identities are looked up with `tools`, such as Git with the scratch
/// upstream's home.
pub async fn start_own_with(base_dir: &Path, tools: Tools) -> (Arc<Own>, String) {
    let own = Own::open_with(base_dir, base_dir, tools).unwrap();
    own.set_server_program(env!("CARGO_BIN_EXE_tern-server").into());
    let token = own
        .access
        .issue_cli_session("harness", jiff::Timestamp::now().as_millisecond())
        .unwrap()
        .token;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("ws://{}/ws", listener.local_addr().unwrap());
    tokio::spawn(own::serve(listener, own.clone()));
    (own, connect_address(address, token))
}

pub fn connect_address(address: String, token: String) -> String {
    format!("{address}#{token}")
}

pub async fn open(address_and_token: &str) -> Socket {
    let (address, token) = address_and_token.split_once('#').unwrap();
    connect(address, token).await
}

pub static TIME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\d{4}-\d{2}-\d{2}[T ]\d{2}:\d{2}:\d{2}(?:\.\d+)?Z?").unwrap());
pub static UUID: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}").unwrap()
});

/// Times in epoch milliseconds, as a thread's opens keep them.
pub static MILLIS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b1[789]\d{11}\b").unwrap());

/// Text with the workspace root, times and random ids taken out.
pub fn normalize(text: &str, root: &Path) -> String {
    let text = text.replace(&*root.to_string_lossy(), ROOT);
    let text = TIME.replace_all(&text, "<time>");
    let text = MILLIS.replace_all(&text, "<millis>");
    UUID.replace_all(&text, "<uuid>").into_owned()
}

pub fn normalize_value(value: &Value, root: &Path) -> Value {
    serde_json::from_str(&normalize(&value.to_string(), root)).unwrap()
}

/// Every table's rows as normalized JSON lines, sorted.
pub fn dump(db: &Path, root: &Path, only: Option<&[&str]>) -> BTreeMap<String, Vec<String>> {
    let connection = Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let tables: Vec<String> = connection
        .prepare(
            "SELECT name FROM sqlite_schema WHERE type = 'table' AND name NOT LIKE 'sqlite_%' \
             AND sql NOT LIKE 'CREATE VIRTUAL TABLE%' ORDER BY name",
        )
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    let mut dumped = BTreeMap::new();
    for table in tables {
        if only.is_some_and(|only| !only.contains(&table.as_str())) {
            continue;
        }
        let mut statement = connection
            .prepare(&format!("SELECT * FROM \"{table}\""))
            .unwrap();
        let columns: Vec<String> = statement.column_names().map(ToOwned::to_owned).collect();
        let mut objects: Vec<serde_json::Map<String, Value>> = statement
            .query_map([], |row| {
                let mut object = serde_json::Map::new();
                for (index, column) in columns.iter().enumerate() {
                    let value = match row.get_ref(index)? {
                        ValueRef::Null => Value::Null,
                        ValueRef::Integer(value) => json!(value),
                        ValueRef::Real(value) => json!(value),
                        ValueRef::Text(text) => json!(String::from_utf8_lossy(text)),
                        ValueRef::Blob(blob) => json!(format!("<{} bytes>", blob.len())),
                    };
                    object.insert(column.clone(), value);
                }
                Ok(object)
            })
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        if table == "orchestration_events" {
            order_delivered_handoffs(&mut objects);
        }
        for row in &mut objects {
            omit_run_failure_extension(&table, row);
        }
        let mut rows: Vec<String> = objects
            .into_iter()
            .map(|object| normalize(&Value::Object(object).to_string(), root))
            .collect();
        rows.sort();
        dumped.insert(table, rows);
    }
    dumped
}

/// Compare the upstream run shape. Own mode's additional failure field is tested in
/// `own_turn_failure`; the matching error turn items are still compared in both servers.
fn omit_run_failure_extension(table: &str, row: &mut serde_json::Map<String, Value>) {
    if table != "orchestration_v2_projection_runs"
        && !(table == "orchestration_events" && row["event_type"] == "run.updated")
    {
        return;
    }
    let Some(mut run) = row["payload_json"]
        .as_str()
        .and_then(|payload| serde_json::from_str::<serde_json::Map<String, Value>>(payload).ok())
    else {
        return;
    };
    if run.shift_remove("failure").is_some() {
        row.insert("payload_json".into(), Value::Object(run).to_string().into());
    }
}

/// Whether an event was ingested from a provider session's stream.
fn ingested(event: &serde_json::Map<String, Value>) -> bool {
    event["event_id"]
        .as_str()
        .is_some_and(|id| id.contains(":provider-session:"))
}

/// Puts each context handoff a turn's start delivered ahead of the ingested events it landed
/// among, the events keeping the positions they took.
///
/// Once the provider accepted a turn's prompt, the start records the handoffs it delivered
/// (`persistHandoff` in `ProviderTurnStartService.ts`, `persist_handoffs` in own mode), while the
/// session's stream ingests the turn's first events (`provider-turn.updated`,
/// `provider-thread.updated`) on its own fiber, or task. Either writes first, in upstream as in
/// own mode, so the two logs hold the same events with the handoff at different places among
/// those. Every other event keeps its place, and a handoff with anything else between it and the
/// ingested events still compares where it is.
pub fn order_delivered_handoffs(events: &mut [serde_json::Map<String, Value>]) {
    let floats = |event: &serde_json::Map<String, Value>| {
        event["event_type"] == "context-handoff.updated"
            && event["command_id"].is_null()
            && !ingested(event)
    };
    let mut streams: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (index, event) in events.iter().enumerate() {
        let stream = event["stream_id"].as_str().unwrap_or_default().to_owned();
        streams.entry(stream).or_default().push(index);
    }
    for mut indices in streams.into_values() {
        indices.sort_by_key(|&index| events[index]["sequence"].as_i64());
        // Each run of the stream's events that are all ingested or delivered handoffs.
        let mut start = 0;
        while start < indices.len() {
            let racing = |index: usize| ingested(&events[index]) || floats(&events[index]);
            if !racing(indices[start]) {
                start += 1;
                continue;
            }
            let mut end = start;
            while end < indices.len() && racing(indices[end]) {
                end += 1;
            }
            let window = &indices[start..end];
            let (handoffs, others): (Vec<usize>, Vec<usize>) =
                window.iter().partition(|&&index| floats(&events[index]));
            if !handoffs.is_empty() && !others.is_empty() {
                let places: Vec<(Value, Value)> = window
                    .iter()
                    .map(|&index| {
                        (
                            events[index]["sequence"].clone(),
                            events[index]["stream_version"].clone(),
                        )
                    })
                    .collect();
                for (&index, (sequence, version)) in handoffs.iter().chain(&others).zip(places) {
                    events[index].insert("sequence".into(), sequence);
                    events[index].insert("stream_version".into(), version);
                }
            }
            start = end;
        }
    }
}

/// The event log's rows (`orchestration_events` of a [`dump`]) with each session status's
/// sequence and stream version taken out, and the other events numbered as if those were not
/// there.
///
/// A session's status (`provider-session.updated`) is written by its pump as it arrives, while
/// the runs write the events around it on their own tasks, in upstream as in own mode, so where
/// it lands among them depends on timing; a Claude session reports itself ready while its first
/// turn's provider thread is written. A subagent's event that stores its prompt by reference
/// (`promptSequence`) names the event that holds it, which is renumbered the same way.
pub fn session_status_apart(rows: Vec<String>) -> Vec<String> {
    let mut events: Vec<Value> = rows
        .iter()
        .map(|row| serde_json::from_str(row).unwrap())
        .collect();
    events.sort_by_key(|event| event["sequence"].as_i64());
    let mut sequence = 0;
    let mut versions: BTreeMap<String, i64> = BTreeMap::new();
    let mut renumbered: BTreeMap<i64, i64> = BTreeMap::new();
    for event in &mut events {
        if event["event_type"] == "provider-session.updated" {
            event["sequence"] = Value::Null;
            event["stream_version"] = Value::Null;
            continue;
        }
        sequence += 1;
        if let Some(raw) = event["sequence"].as_i64() {
            renumbered.insert(raw, sequence);
        }
        event["sequence"] = json!(sequence);
        let version = versions
            .entry(event["stream_id"].as_str().unwrap_or_default().to_owned())
            .or_default();
        *version += 1;
        event["stream_version"] = json!(*version);
    }
    for event in &mut events {
        if let Some(payload) = renumbered_prompt(&event["payload_json"], &renumbered) {
            event["payload_json"] = json!(payload);
        }
    }
    events.iter().map(Value::to_string).collect()
}

/// An event's payload (`payload_json`) with the event its `promptSequence` names renumbered by
/// `renumbered`, or `None` when it names none.
pub fn renumbered_prompt(payload: &Value, renumbered: &BTreeMap<i64, i64>) -> Option<String> {
    let mut payload: Value = serde_json::from_str(payload.as_str()?).ok()?;
    let raw = payload.get("promptSequence")?.as_i64()?;
    payload["promptSequence"] = json!(renumbered.get(&raw).copied());
    Some(payload.to_string())
}

/// Every row in one dump and not the other, by table.
pub fn table_differences(
    upstream: &BTreeMap<String, Vec<String>>,
    own: &BTreeMap<String, Vec<String>>,
) -> Vec<String> {
    let mut differences = Vec::new();
    let names: std::collections::BTreeSet<&String> = upstream.keys().chain(own.keys()).collect();
    for name in names {
        if RUNTIME_TABLES.contains(&name.as_str()) {
            continue;
        }
        let empty = Vec::new();
        let (left, right) = (
            upstream.get(name).unwrap_or(&empty),
            own.get(name).unwrap_or(&empty),
        );
        for row in left.iter().filter(|row| !right.contains(row)) {
            differences.push(format!("{name}: only upstream has {row}"));
        }
        for row in right.iter().filter(|row| !left.contains(row)) {
            differences.push(format!("{name}: only own mode has {row}"));
        }
    }
    differences
}

/// Whether two values print the same. `Value`'s own equality ignores the order of an object's
/// keys, which upstream's answers keep.
pub fn same_text(left: &Value, right: &Value) -> bool {
    serde_json::to_string(left).unwrap() == serde_json::to_string(right).unwrap()
}

pub fn reply_differences(upstream: &[Value], own: &[Value]) -> Vec<String> {
    upstream
        .iter()
        .zip(own)
        .filter(|(upstream, own)| !same_text(&upstream["exit"], &own["exit"]))
        .map(|(upstream, own)| {
            format!(
                "{}: upstream answered {}, own mode {}",
                upstream["step"], upstream["exit"], own["exit"]
            )
        })
        .collect()
}

pub fn settings_text(base_dir: &Path) -> Option<String> {
    std::fs::read_to_string(base_dir.join("userdata/settings.json")).ok()
}

/// Keys upstream's settings normalization writes whenever it saves the
/// file, which own mode leaves to PR 15.
pub const NORMALIZED_SETTINGS: &[&str] = &["projectSettingsFolded", "idleCompaction"];

/// The settings without what upstream's normalization adds, a missing file
/// reading as `{}`.
pub fn comparable_settings(text: Option<&str>) -> Value {
    let mut settings: Value = text
        .and_then(|text| serde_json::from_str(text).ok())
        .unwrap_or_else(|| json!({}));
    if let Some(settings) = settings.as_object_mut() {
        for key in NORMALIZED_SETTINGS {
            settings.remove(*key);
        }
    }
    settings
}

/// A scratch upstream server, stopped when dropped.
pub struct Upstream {
    child: Child,
    pub port: u16,
    pub token: String,
    pub base_dir: PathBuf,
}

impl Upstream {
    pub fn pid(&self) -> u32 {
        self.child.id()
    }
}

/// A process's resident memory in KB, from `ps`.
pub fn rss_kb(pid: u32) -> u64 {
    let output = Command::new("ps")
        .args(["-o", "rss=", "-p", &pid.to_string()])
        .output()
        .unwrap();
    String::from_utf8_lossy(&output.stdout)
        .trim()
        .parse()
        .unwrap_or(0)
}

impl Drop for Upstream {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

pub fn answers_http(port: u16) -> bool {
    let Ok(mut stream) = StdTcpStream::connect(("127.0.0.1", port)) else {
        return false;
    };
    let _ =
        stream.write_all(b"GET /.well-known/t3/environment HTTP/1.0\r\nHost: 127.0.0.1\r\n\r\n");
    let mut head = [0; 12];
    stream.read_exact(&mut head).is_ok() && head.ends_with(b"200")
}

pub fn start_upstream(checkout: &Path, node: &Path, scratch: &Path) -> Upstream {
    start_upstream_with(checkout, node, scratch, &[])
}

/// [`start_upstream`] with `env` set on top, such as a `PATH` with fake source control CLIs.
pub fn start_upstream_with(
    checkout: &Path,
    node: &Path,
    scratch: &Path,
    env: &[(&str, String)],
) -> Upstream {
    let home = scratch.join("upstream-home");
    let base_dir = scratch.join("upstream");
    std::fs::create_dir_all(&home).unwrap();
    // `TERN_UPSTREAM_PORT` keeps it on a port the caller chose.
    let port = std::env::var("TERN_UPSTREAM_PORT")
        .ok()
        .and_then(|port| port.parse().ok())
        .unwrap_or_else(free_port);
    let log = std::fs::File::create(scratch.join("upstream.log")).unwrap();
    let node_command = |args: &[&str]| {
        let mut command = Command::new(node);
        command
            .current_dir(checkout)
            .env("HOME", &home)
            .env_remove("T3CODE_HOME")
            // No source control CLI login reaches the scratch server.
            .env_remove("GH_TOKEN")
            .env_remove("GITHUB_TOKEN")
            .env_remove("GH_ENTERPRISE_TOKEN")
            .env_remove("GITLAB_TOKEN")
            .env_remove("XDG_CONFIG_HOME")
            .envs(env.iter().map(|(name, value)| (name, value)))
            .arg("apps/server/src/bin.ts")
            .args(args)
            .arg("--base-dir")
            .arg(&base_dir);
        command
    };
    let child = node_command(&["serve", "--host", "127.0.0.1", "--port", &port.to_string()])
        .stdout(log.try_clone().unwrap())
        .stderr(log)
        .spawn()
        .unwrap();
    eprintln!("upstream server: pid {}, port {port}", child.id());
    let mut upstream = Upstream {
        child,
        port,
        token: String::new(),
        base_dir: base_dir.clone(),
    };
    for _ in 0..120 {
        if answers_http(port) {
            break;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    assert!(
        answers_http(port),
        "upstream did not start; see upstream.log"
    );
    // Upstream folds and writes its settings once it has started.
    for _ in 0..40 {
        if settings_text(&upstream.base_dir).is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    let output = node_command(&["auth", "session", "issue", "--token-only"])
        .output()
        .unwrap();
    assert!(output.status.success(), "a token is issued");
    upstream.token = String::from_utf8(output.stdout).unwrap().trim().to_owned();
    upstream
}

/// The Claude adapter run from source with `node`, as own mode runs it in development. Fails
/// saying what to run when its packages are not installed in `bridge/`.
pub fn source_bridge(node: &Path) -> tern_server::bridge::Command {
    if let Some(missing) = own::source_bridge_missing() {
        panic!("{missing}");
    }
    own::source_bridge(node)
}

/// An empty scratch folder for one test, removed when the guard drops, and its canonical path.
pub fn scratch() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().canonicalize().unwrap();
    (dir, path)
}

/// The Node a test runs: `TERN_NODE`, or the first `node` on `PATH`.
pub fn node() -> PathBuf {
    if let Some(node) = std::env::var_os("TERN_NODE") {
        return PathBuf::from(node);
    }
    std::env::var_os("PATH")
        .into_iter()
        .flat_map(|path| std::env::split_paths(&path).collect::<Vec<_>>())
        .map(|dir| dir.join("node"))
        .find(|node| node.is_file())
        .expect("Node is on PATH, or TERN_NODE names it")
}

pub fn scratch_dir() -> PathBuf {
    let dir = PathBuf::from(
        std::env::var("TERN_HARNESS_DIR").expect("TERN_HARNESS_DIR names a scratch folder"),
    );
    let live = std::env::home_dir().unwrap().join(".t3");
    assert!(
        !dir.starts_with(&live),
        "the harness never runs in {}",
        live.display()
    );
    std::fs::create_dir_all(&dir).unwrap();
    let dir = std::fs::canonicalize(&dir).unwrap();
    assert!(
        std::fs::read_dir(&dir).unwrap().next().is_none(),
        "TERN_HARNESS_DIR must be empty"
    );
    dir
}

/// What a stream sent: its items in order, and its exit once it ended.
#[derive(Debug, Default)]
pub struct Streamed {
    pub items: Vec<Value>,
    pub exit: Option<Value>,
}

/// Starts a streaming request.
pub async fn start_stream(socket: &mut Socket, id: u64, method: &str, payload: &Value) {
    let request = json!({ "_tag": "Request", "id": id.to_string(), "tag": method, "payload": payload, "headers": [] });
    socket
        .send(Message::text(request.to_string()))
        .await
        .unwrap();
}

/// Reads a stream's chunks, acknowledging each, until it ends, `done` holds for its items, or
/// nothing arrives for `quiet`.
pub async fn collect(
    socket: &mut Socket,
    id: u64,
    streamed: &mut Streamed,
    done: impl Fn(&[Value]) -> bool,
    quiet: Duration,
) {
    let key = id.to_string();
    while streamed.exit.is_none() && !done(&streamed.items) {
        let Ok(message) = tokio::time::timeout(quiet, socket.next()).await else {
            return;
        };
        let Some(Ok(Message::Text(text))) = message else {
            if message.is_none() {
                return;
            }
            continue;
        };
        let value: Value = serde_json::from_str(&text).unwrap();
        for message in value.as_array().cloned().unwrap_or_else(|| vec![value]) {
            match message["_tag"].as_str() {
                Some("Ping") => {
                    socket
                        .send(Message::text(r#"{"_tag":"Pong"}"#))
                        .await
                        .unwrap();
                }
                Some("Chunk") if message["requestId"] == key.as_str() => {
                    streamed
                        .items
                        .extend(message["values"].as_array().cloned().unwrap_or_default());
                    let ack = json!({ "_tag": "Ack", "requestId": key });
                    socket.send(Message::text(ack.to_string())).await.unwrap();
                }
                Some("Exit") if message["requestId"] == key.as_str() => {
                    streamed.exit = Some(message["exit"].clone());
                }
                _ => {}
            }
        }
    }
}

/// A thread's `orchestration.subscribeThread` stream, read in the background.
pub struct ThreadWatch {
    thread: String,
    stop: Arc<std::sync::atomic::AtomicBool>,
    seen: Arc<std::sync::atomic::AtomicI64>,
    task: tokio::task::JoinHandle<Streamed>,
}

/// Subscribes to a thread and reads its stream until [`ThreadWatch::finish`]. It returns once
/// the opening snapshot arrived, so the snapshot holds what was written before and the stream's
/// events what is written after, however long the server takes to answer.
pub async fn watch_thread(address: &str, thread: &str) -> ThreadWatch {
    use std::sync::atomic::Ordering;
    let mut socket = open(address).await;
    let payload = json!({
        "threadId": thread,
        "requestCompletionMarker": true,
        "acceptBoundedSnapshot": false,
    });
    start_stream(&mut socket, 1, "orchestration.subscribeThread", &payload).await;
    let mut streamed = Streamed::default();
    collect(
        &mut socket,
        1,
        &mut streamed,
        |items| items.iter().any(|item| item["kind"] == "synchronized"),
        Duration::from_secs(60),
    )
    .await;
    assert!(
        streamed
            .items
            .iter()
            .any(|item| item["kind"] == "synchronized"),
        "{thread}'s stream opened"
    );
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let seen = Arc::new(std::sync::atomic::AtomicI64::new(0));
    let (stopped, last) = (stop.clone(), seen.clone());
    let task = tokio::spawn(async move {
        while !stopped.load(Ordering::Relaxed) && streamed.exit.is_none() {
            collect(
                &mut socket,
                1,
                &mut streamed,
                |_| false,
                Duration::from_millis(50),
            )
            .await;
            let newest = streamed
                .items
                .iter()
                .filter_map(|item| item["sequence"].as_i64())
                .max()
                .unwrap_or(0);
            last.store(newest, Ordering::Relaxed);
        }
        streamed
    });
    ThreadWatch {
        thread: thread.to_owned(),
        stop,
        seen,
        task,
    }
}

impl ThreadWatch {
    /// Stops reading once the stream carried the thread's last event in `db`, and returns what
    /// it read.
    pub async fn finish(self, db: &Path) -> Streamed {
        use std::sync::atomic::Ordering;
        let newest: i64 = Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap()
            .query_row(
                "SELECT COALESCE(MAX(sequence), 0) FROM orchestration_events WHERE stream_id = ?1",
                [&self.thread],
                |row| row.get(0),
            )
            .unwrap();
        let started = std::time::Instant::now();
        while self.seen.load(Ordering::Relaxed) < newest && !self.task.is_finished() {
            assert!(
                started.elapsed() < Duration::from_secs(60),
                "{}'s stream never carried event {newest}",
                self.thread
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        self.stop.store(true, Ordering::Relaxed);
        self.task.await.unwrap()
    }
}

/// A plain HTTP GET: its status and body.
pub async fn http_get(port: u16, path: &str, headers: &[(&str, &str)]) -> (u16, String) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let mut request =
        format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n");
    for (name, value) in headers {
        request.push_str(&format!("{name}: {value}\r\n"));
    }
    request.push_str("\r\n");
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut response = Vec::new();
    tokio::time::timeout(Duration::from_secs(60), stream.read_to_end(&mut response))
        .await
        .expect("an answer in time")
        .unwrap();
    let split = response
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .unwrap_or(response.len());
    let head = String::from_utf8_lossy(&response[..split]).to_ascii_lowercase();
    let mut body = response.get(split + 4..).unwrap_or_default().to_vec();
    let status = head
        .split(' ')
        .nth(1)
        .and_then(|status| status.parse().ok())
        .unwrap_or(0);
    if head.contains("transfer-encoding: chunked") {
        let mut decoded = Vec::new();
        let mut rest = &body[..];
        while let Some(line) = rest.windows(2).position(|window| window == b"\r\n") {
            let size = usize::from_str_radix(String::from_utf8_lossy(&rest[..line]).trim(), 16)
                .unwrap_or(0);
            if size == 0 {
                break;
            }
            decoded.extend_from_slice(&rest[line + 2..line + 2 + size]);
            rest = &rest[line + 4 + size..];
        }
        body = decoded;
    }
    let body = String::from_utf8(body).unwrap();
    (status, body)
}

// ---- Recording ----

/// Every table's rows, the workspace root taken out, so a replay can load them.
pub fn raw_rows(db: &Path, root: &Path, skipped: &[&str]) -> BTreeMap<String, Vec<Value>> {
    let connection =
        Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let tables: Vec<String> = connection
        .prepare(
            // `sqlite_sequence` too: new events continue the recorded sequences, rows of threads
            // left out or not.
            "SELECT name FROM sqlite_schema WHERE type = 'table' \
             AND (name NOT LIKE 'sqlite_%' OR name = 'sqlite_sequence') \
             AND sql NOT LIKE 'CREATE VIRTUAL TABLE%' ORDER BY name",
        )
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    let mut rows_by_table = BTreeMap::new();
    for table in tables {
        // The search index's tables rebuild from the messages.
        if skipped.contains(&table.as_str()) || table.contains("_search_") {
            continue;
        }
        // A table without a rowid keeps its primary key's order.
        let order = if connection
            .prepare(&format!("SELECT rowid FROM \"{table}\" LIMIT 0"))
            .is_ok()
        {
            "rowid"
        } else {
            "1"
        };
        let mut statement = connection
            .prepare(&format!("SELECT * FROM \"{table}\" ORDER BY {order}"))
            .unwrap();
        let columns: Vec<String> = statement.column_names().map(ToOwned::to_owned).collect();
        let rows: Vec<Value> = statement
            .query_map([], |row| {
                let mut object = serde_json::Map::new();
                for (index, column) in columns.iter().enumerate() {
                    let value = match row.get_ref(index)? {
                        rusqlite::types::ValueRef::Null => Value::Null,
                        rusqlite::types::ValueRef::Integer(value) => json!(value),
                        rusqlite::types::ValueRef::Real(value) => json!(value),
                        rusqlite::types::ValueRef::Text(text) => json!(
                            String::from_utf8_lossy(text).replace(&*root.to_string_lossy(), ROOT)
                        ),
                        rusqlite::types::ValueRef::Blob(_) => panic!("{table} holds a blob"),
                    };
                    object.insert(column.clone(), value);
                }
                Ok(Value::Object(object))
            })
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        if !rows.is_empty() {
            rows_by_table.insert(table, rows);
        }
    }
    rows_by_table
}

/// Loads recorded rows into a database, the workspace root put back.
pub fn load_rows(db: &Path, root: &Path, tables: &BTreeMap<String, Vec<Value>>) {
    let mut connection = Connection::open(db).unwrap();
    let transaction = connection.transaction().unwrap();
    for (table, rows) in tables {
        transaction
            .execute(&format!("DELETE FROM \"{table}\""), [])
            .unwrap();
        for row in rows {
            let object = row.as_object().unwrap();
            let columns: Vec<String> = object.keys().map(|key| format!("\"{key}\"")).collect();
            let marks: Vec<String> = (1..=object.len())
                .map(|index| format!("?{index}"))
                .collect();
            let values: Vec<rusqlite::types::Value> = object
                .values()
                .map(|value| match value {
                    Value::Null => rusqlite::types::Value::Null,
                    Value::Number(number) if number.is_i64() => {
                        rusqlite::types::Value::Integer(number.as_i64().unwrap())
                    }
                    Value::Number(number) => rusqlite::types::Value::Real(number.as_f64().unwrap()),
                    Value::String(text) => {
                        rusqlite::types::Value::Text(text.replace(ROOT, &root.to_string_lossy()))
                    }
                    other => panic!("{table} holds {other}"),
                })
                .collect();
            transaction
                .execute(
                    &format!(
                        "INSERT INTO \"{table}\" ({}) VALUES ({})",
                        columns.join(", "),
                        marks.join(", ")
                    ),
                    rusqlite::params_from_iter(values),
                )
                .unwrap();
        }
    }
    transaction.commit().unwrap();
}

/// FNV-1a over a text, with its length: what a recording keeps of an answer or a table.
pub fn digest(text: &str) -> Value {
    let hash = text.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    });
    json!({ "fnv": format!("{hash:016x}"), "bytes": text.len() })
}

/// A CA and a certificate for `127.0.0.1` it signed, in `dir`, made with OpenSSL.
pub fn certificates(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    let openssl = |args: &[&str]| {
        let output = Command::new("openssl")
            .current_dir(dir)
            .args(args)
            .output()
            .expect("openssl runs");
        assert!(
            output.status.success(),
            "openssl {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    openssl(&[
        "req",
        "-x509",
        "-newkey",
        "rsa:2048",
        "-nodes",
        "-keyout",
        "ca.key",
        "-out",
        "ca.pem",
        "-days",
        "2",
        "-subj",
        "/CN=tern harness CA",
        "-addext",
        "basicConstraints=critical,CA:TRUE",
        "-addext",
        "keyUsage=critical,keyCertSign",
    ]);
    openssl(&[
        "req",
        "-newkey",
        "rsa:2048",
        "-nodes",
        "-keyout",
        "key.pem",
        "-out",
        "leaf.csr",
        "-subj",
        "/CN=127.0.0.1",
    ]);
    std::fs::write(
        dir.join("leaf.ext"),
        "subjectAltName=IP:127.0.0.1\nbasicConstraints=CA:FALSE\nextendedKeyUsage=serverAuth\n",
    )
    .unwrap();
    openssl(&[
        "x509",
        "-req",
        "-in",
        "leaf.csr",
        "-CA",
        "ca.pem",
        "-CAkey",
        "ca.key",
        "-CAcreateserial",
        "-out",
        "cert.pem",
        "-days",
        "2",
        "-extfile",
        "leaf.ext",
    ]);
}

/// The shell profiles a login shell reads.
const PROFILES: &[&str] = &[
    ".zshenv",
    ".zprofile",
    ".zshrc",
    ".zlogin",
    ".bash_profile",
    ".profile",
    ".bashrc",
];

/// A scratch home whose shell profiles pin `PATH`, so a server that reads its login shell's
/// `PATH` gets `path`, not the developer's.
pub fn pinned_home(home: &Path, path: &str) {
    std::fs::create_dir_all(home).unwrap();
    for profile in PROFILES {
        std::fs::write(home.join(profile), format!("export PATH='{path}'\n")).unwrap();
    }
}

/// Sends one streaming request and returns its items and its exit, acknowledging each chunk.
pub async fn call_stream(
    socket: &mut Socket,
    id: u64,
    method: &str,
    payload: &Value,
) -> (Vec<Value>, Value) {
    let request = json!({ "_tag": "Request", "id": id.to_string(), "tag": method, "payload": payload, "headers": [] });
    socket
        .send(Message::text(request.to_string()))
        .await
        .unwrap();
    let key = id.to_string();
    let mut items = Vec::new();
    loop {
        let message = tokio::time::timeout(Duration::from_secs(120), socket.next())
            .await
            .expect("an answer in time")
            .expect("the socket is open")
            .unwrap();
        let Message::Text(text) = message else {
            continue;
        };
        let value: Value = serde_json::from_str(&text).unwrap();
        for message in value.as_array().cloned().unwrap_or_else(|| vec![value]) {
            match message["_tag"].as_str() {
                Some("Ping") => {
                    socket
                        .send(Message::text(r#"{"_tag":"Pong"}"#))
                        .await
                        .unwrap();
                }
                Some("Chunk") if message["requestId"] == key.as_str() => {
                    items.extend(message["values"].as_array().cloned().unwrap_or_default());
                    let ack = json!({ "_tag": "Ack", "requestId": key });
                    socket.send(Message::text(ack.to_string())).await.unwrap();
                }
                Some("Exit") if message["requestId"] == key.as_str() => {
                    return (items, message["exit"].clone());
                }
                _ => {}
            }
        }
    }
}
