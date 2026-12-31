//! What tern-server's tests share: own mode on a scratch folder and a socket to it, streams,
//! table dumps and answers compared with what upstream recorded in `fixtures/`, scratch folders
//! and Node for the tests that need it, and a provider that runs in the test process
//! (`fake_provider`).

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

pub mod fake_provider;
pub mod paths;
pub mod ports;
pub mod replay;
pub mod tls;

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
/// Tables a server writes on its own while it runs, which no command here
/// touches: sessions and pairing links for its clients.
pub const RUNTIME_TABLES: &[&str] = &["auth_sessions", "auth_pairing_links"];

/// How long a test waits for what must come. It only stops a test that hangs, so it is far more
/// than a slow computer needs.
pub const PATIENCE: Duration = Duration::from_secs(60);

pub type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

pub type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// Git in a scratch repository, bounded so a stalled process fails the test instead of
/// hanging it.
pub fn git(dir: &Path, args: &[&str]) -> std::io::Result<()> {
    run_git(Command::new("git"), dir, args)
}

/// What Git answers in `dir`.
pub fn said(dir: &Path, args: &[&str]) -> TestResult<String> {
    let output = Command::new("git").arg("-C").arg(dir).args(args).output()?;
    if !output.status.success() {
        let error = String::from_utf8_lossy(&output.stderr);
        return Err(format!("git {args:?} in {}: {error}", dir.display()).into());
    }
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}

/// Fixed dates keep the commits in both recorded workspaces identical.
pub fn recorded_git(dir: &Path, args: &[&str]) -> std::io::Result<()> {
    let mut command = Command::new("git");
    command
        .args(["-c", "advice.detachedHead=false"])
        .env("GIT_AUTHOR_DATE", "2026-12-01T00:00:00Z")
        .env("GIT_COMMITTER_DATE", "2026-12-01T00:00:00Z")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE");
    run_git(command, dir, args)
}

/// Makes the folder at `link` lead to `target`: a symlink, or on Windows, where a symlink needs
/// Developer Mode, a junction.
#[cfg(unix)]
pub fn link_folder(target: &Path, link: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

#[cfg(windows)]
pub fn link_folder(target: &Path, link: &Path) -> std::io::Result<()> {
    // `mklink` takes a `/` in a path for a switch.
    let (target, link) = (std::path::absolute(target)?, std::path::absolute(link)?);
    let mut command = Command::new("cmd");
    command
        .args(["/d", "/c", "mklink", "/J"])
        .args([&link, &target]);
    run_bounded(command, &format!("mklink /J {}", link.display()))
}

fn run_git(mut command: Command, dir: &Path, args: &[&str]) -> std::io::Result<()> {
    command
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "user.name=tern",
            "-c",
            "user.email=tern@example.invalid",
        ])
        .args(["-c", "init.defaultBranch=main"])
        .args(args);
    run_bounded(command, &format!("git {args:?} in {}", dir.display()))
}

/// Runs a fixture's `command`, which errors name `what`, and stops it when it stalls.
fn run_bounded(mut command: Command, what: &str) -> std::io::Result<()> {
    use std::io::{Read, Seek};
    // A pipe can fill before the parent finishes waiting.
    let mut errors = tempfile::tempfile()?;
    let mut child = command
        .stdout(Stdio::null())
        .stderr(errors.try_clone()?)
        .spawn()?;
    let deadline = std::time::Instant::now() + PATIENCE;
    loop {
        let failure = match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(status)) => {
                errors.rewind()?;
                let mut message = Vec::new();
                errors.read_to_end(&mut message)?;
                return Err(std::io::Error::other(format!(
                    "{what} exited with {status}: {}",
                    String::from_utf8_lossy(&message)
                )));
            }
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(20));
                continue;
            }
            Ok(None) => std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                format!("{what} took over {PATIENCE:?}"),
            ),
            Err(error) => error,
        };
        let _ = child.kill();
        let _ = child.wait();
        return Err(failure);
    }
}

/// The login shell a scratch server's terminals and `PATH` probe run: the Mac's zsh, or bash
/// where there is none, as on CI's Linux runners, where a missing shell would leave a terminal's
/// first output to timing.
#[cfg(unix)]
pub fn login_shell() -> &'static str {
    if Path::new("/bin/zsh").exists() {
        "/bin/zsh"
    } else {
        "/bin/bash"
    }
}

pub fn repository(path: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(path)?;
    git(path, &["init", "-q"])
}

pub async fn connect(address: &str, token: &str) -> TestResult<Socket> {
    Ok(connect_with_status(address, Some(token))
        .await?
        .map_err(|status| format!("test WebSocket upgrade returned HTTP {status}"))?)
}

/// Keeps an HTTP upgrade refusal separate from an unexpected transport error.
pub async fn connect_with_status(
    address: &str,
    token: Option<&str>,
) -> TestResult<Result<Socket, u16>> {
    let mut request = address
        .into_client_request()
        .map_err(|error| format!("build test WebSocket request: {error}"))?;
    if let Some(token) = token {
        request.headers_mut().insert(
            "authorization",
            format!("Bearer {token}")
                .parse()
                .map_err(|_| "invalid test WebSocket authorization header")?,
        );
    }
    match tokio_tungstenite::connect_async(request).await {
        Ok((socket, _)) => Ok(Ok(socket)),
        Err(tokio_tungstenite::tungstenite::Error::Http(response)) => {
            Ok(Err(response.status().as_u16()))
        }
        Err(error) => Err(format!("connect test WebSocket: {error}").into()),
    }
}

pub async fn serve_on_loopback(own: Arc<Own>) -> std::io::Result<std::net::SocketAddr> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    tokio::spawn(own::serve(listener, own));
    Ok(address)
}

/// Sends one request and returns its exit, answering pings meanwhile.
pub async fn call(
    socket: &mut Socket,
    id: u64,
    method: &str,
    payload: &Value,
) -> TestResult<Value> {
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
) -> TestResult<Value> {
    answer(socket, id, method, payload, Some((stream, streamed))).await
}

async fn answer(
    socket: &mut Socket,
    id: u64,
    method: &str,
    payload: &Value,
    stream: Option<(u64, &mut Streamed)>,
) -> TestResult<Value> {
    start_stream(socket, id, method, payload).await?;
    let key = id.to_string();
    let mut stream = stream.map(|(id, streamed)| (id.to_string(), streamed));
    loop {
        let message = next_message(socket, id, method).await?;
        let Message::Text(text) = message else {
            continue;
        };
        let value: Value = serde_json::from_str(&text)?;
        for message in value.as_array().cloned().unwrap_or_else(|| vec![value]) {
            match message["_tag"].as_str() {
                Some("Ping") => pong(socket).await?,
                Some("Exit") if message["requestId"] == key.as_str() => {
                    return Ok(message["exit"].clone());
                }
                tag => {
                    if let Some((stream_id, streamed)) = stream.as_mut()
                        && message["requestId"] == stream_id.as_str()
                    {
                        match tag {
                            Some("Chunk") => {
                                streamed.items.extend(
                                    message["values"].as_array().cloned().unwrap_or_default(),
                                );
                                ack(socket, stream_id).await?;
                            }
                            Some("Exit") => streamed.exit = Some(message["exit"].clone()),
                            _ => {}
                        }
                    }
                }
            }
        }
    }
}

async fn next_message(socket: &mut Socket, id: u64, method: &str) -> TestResult<Message> {
    Ok(tokio::time::timeout(PATIENCE, socket.next())
        .await
        .map_err(|_| format!("{method} request {id} timed out after {PATIENCE:?}"))?
        .ok_or_else(|| format!("WebSocket closed before {method} request {id} completed"))?
        .map_err(|error| format!("receive {method} request {id}: {error}"))?)
}

async fn pong(socket: &mut Socket) -> TestResult {
    socket.send(Message::text(r#"{"_tag":"Pong"}"#)).await?;
    Ok(())
}

async fn ack(socket: &mut Socket, key: &str) -> TestResult {
    let ack = json!({ "_tag": "Ack", "requestId": key });
    socket.send(Message::text(ack.to_string())).await?;
    Ok(())
}

pub async fn start_own(base_dir: &Path) -> TestResult<(Arc<Own>, String)> {
    start_own_with(base_dir, Tools::system()).await
}

/// Git, ssh, terminals and scripts as a server started with `home` runs them, without the
/// developer's own config, shell startup files or shell history.
pub fn scratch_tools(home: &Path) -> Tools {
    let mut tools = Tools::system();
    let app_data = home.join("AppData");
    tools.env = vec![
        ("HOME".into(), Some(home.into())),
        ("USERPROFILE".into(), Some(home.into())),
        ("APPDATA".into(), Some(app_data.join("Roaming").into())),
        ("LOCALAPPDATA".into(), Some(app_data.join("Local").into())),
        ("XDG_CONFIG_HOME".into(), None),
        ("ZDOTDIR".into(), None),
    ];
    tools
}

/// Own mode whose repository identities are looked up with `tools`, such as Git with a scratch
/// home.
pub async fn start_own_with(base_dir: &Path, tools: Tools) -> TestResult<(Arc<Own>, String)> {
    let own = Own::open_with(base_dir, base_dir, tools)?;
    own.set_server_program(env!("CARGO_BIN_EXE_tern-server").into());
    let token = own
        .access
        .issue_cli_session("tests", jiff::Timestamp::now().as_millisecond())
        .map_err(|error| format!("issue test server session: {error:?}"))?
        .token;
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|error| format!("bind test server to loopback: {error}"))?;
    let address = format!("ws://{}/ws", listener.local_addr()?);
    tokio::spawn(own::serve(listener, own.clone()));
    Ok((own, connect_address(address, token)))
}

pub fn connect_address(address: String, token: String) -> String {
    format!("{address}#{token}")
}

pub async fn open(address_and_token: &str) -> TestResult<Socket> {
    let (address, token) = address_and_token
        .split_once('#')
        .ok_or("test WebSocket address has no session separator")?;
    connect(address, token).await
}

#[expect(
    clippy::expect_used,
    reason = "the fixed date pattern has bounded digit counts, balanced groups and an escaped decimal point"
)]
pub static TIME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\d{4}-\d{2}-\d{2}[T ]\d{2}:\d{2}:\d{2}(?:\.\d+)?Z?")
        .expect("valid fixed time pattern")
});
#[expect(
    clippy::expect_used,
    reason = "the fixed UUID pattern repeats valid hexadecimal classes with small constant counts"
)]
pub static UUID: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}")
        .expect("valid fixed uuid pattern")
});

/// Times in epoch milliseconds, as a thread's opens keep them.
#[expect(
    clippy::expect_used,
    reason = "the fixed milliseconds pattern uses word boundaries, a digit class and eleven digits"
)]
pub static MILLIS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b1[789]\d{11}\b").expect("valid fixed millis pattern"));

#[expect(
    clippy::expect_used,
    reason = "the fixed trace pattern repeats one valid hexadecimal class between literal quotes"
)]
pub static TRACE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#""traceId":"[0-9a-f]+""#).expect("valid fixed trace pattern"));

pub fn recorded_endpoint(address: &str) -> TestResult<(u16, &str)> {
    let (url, token) = address.split_once('#').ok_or("missing test session")?;
    let port = url
        .strip_prefix("ws://127.0.0.1:")
        .and_then(|rest| rest.split('/').next())
        .ok_or("expected a loopback test server")?
        .parse()?;
    Ok((port, token))
}

/// Text with the workspace root, times and random ids taken out.
pub fn normalize(text: &str, root: &Path) -> String {
    let text = paths::hide(text, &root.to_string_lossy(), ROOT);
    let text = TIME.replace_all(&text, "<time>");
    let text = MILLIS.replace_all(&text, "<millis>");
    UUID.replace_all(&text, "<uuid>").into_owned()
}

pub fn normalize_value(value: &Value, root: &Path) -> serde_json::Result<Value> {
    serde_json::from_str(&normalize(&value.to_string(), root))
}

/// Every table's rows as normalized JSON lines, sorted.
pub fn dump(
    db: &Path,
    root: &Path,
    only: Option<&[&str]>,
) -> rusqlite::Result<BTreeMap<String, Vec<String>>> {
    let connection = Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let tables: Vec<String> = connection
        .prepare(
            "SELECT name FROM sqlite_schema WHERE type = 'table' AND name NOT LIKE 'sqlite_%' \
             AND sql NOT LIKE 'CREATE VIRTUAL TABLE%' ORDER BY name",
        )?
        .query_map([], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let mut dumped = BTreeMap::new();
    for table in tables {
        if only.is_some_and(|only| !only.contains(&table.as_str())) {
            continue;
        }
        let mut statement = connection.prepare(&format!("SELECT * FROM \"{table}\""))?;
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
            })?
            .collect::<rusqlite::Result<_>>()?;
        if table == "orchestration_events" {
            order_delivered_handoffs(&mut objects);
        }
        for row in &mut objects {
            omit_run_failure_extension(&table, row);
            // The recordings predate these columns. Keep any actual defaults in the
            // comparison so a command that unexpectedly sets one still fails it.
            if table == "projection_projects" {
                for column in [
                    "tern_fallback_model_selection_json",
                    "tern_default_runtime_mode",
                ] {
                    if row.get(column).is_some_and(Value::is_null) {
                        row.shift_remove(column);
                    }
                }
            }
        }
        let mut rows: Vec<String> = objects
            .into_iter()
            .map(|object| normalize(&Value::Object(object).to_string(), root))
            .collect();
        rows.sort();
        dumped.insert(table, rows);
    }
    Ok(dumped)
}

/// Compare the run shape upstream recorded. Own mode's additional failure field is tested in
/// `own_turn_failure`; the matching error turn items are still compared.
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
    #[expect(
        clippy::expect_used,
        reason = "Value contains only JSON data with string keys and the in-memory writer cannot fail"
    )]
    let encoded = |value: &Value| serde_json::to_vec(value).expect("JSON value encodes");
    encoded(left) == encoded(right)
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

pub fn free_port() -> std::io::Result<u16> {
    Ok(std::net::TcpListener::bind("127.0.0.1:0")?
        .local_addr()?
        .port())
}

/// The Claude adapter run from source with `node`, as own mode runs it in development. Fails
/// saying what to run when its packages are not installed in `bridge/`.
pub fn source_bridge(node: &Path) -> TestResult<tern_server::bridge::Command> {
    if let Some(missing) = own::source_bridge_missing() {
        return Err(missing.into());
    }
    Ok(own::source_bridge(node))
}

/// [`source_bridge`] in an environment of its own: `home` for its home folder, `scratch` for what it
/// writes, and only Node and the system's programs on `PATH`.
pub fn clean_bridge(
    node: &Path,
    home: &Path,
    scratch: &Path,
) -> TestResult<tern_server::bridge::Command> {
    let mut command = source_bridge(node)?.env("npm_config_offline", "true");
    let programs = node.parent().ok_or("missing Node directory")?;
    command.env.extend(clean_environment(home, &[programs])?);
    for name in TEMPORARY {
        command = command.env(name, scratch);
    }
    command.clear_env = true;
    Ok(command)
}

/// The variables that name the folder for temporary files, the first on Unix and the others on
/// Windows, which without them takes a folder of the system.
pub const TEMPORARY: [&str; 3] = ["TMPDIR", "TMP", "TEMP"];

/// The variables of a user whose home is `home`, for an otherwise empty environment: only
/// `programs` and the system's own programs are on their `PATH`, and temporary files go where
/// they go here.
pub fn clean_environment(home: &Path, programs: &[&Path]) -> TestResult<Vec<(OsString, OsString)>> {
    let mut path: Vec<PathBuf> = programs.iter().map(PathBuf::from).collect();
    match system_root() {
        Some((_, root)) => path.push(Path::new(&root).join("System32")),
        None => path.extend(["/usr/bin".into(), "/bin".into()]),
    }
    let mut environment = vec![
        ("HOME".into(), home.into()),
        ("USERPROFILE".into(), home.into()),
        ("PATH".into(), std::env::join_paths(path)?),
    ];
    environment.extend(system_root());
    environment.extend(
        TEMPORARY
            .iter()
            .filter_map(|name| Some((name.into(), std::env::var_os(name)?))),
    );
    Ok(environment)
}

/// `tern-server`, started by a person whose home is `home` and who has only `programs` and the
/// system's own programs: it finds no CLI of whoever runs the tests, and none of their settings or
/// accounts. It ends when its child is dropped.
pub fn server(home: &Path, programs: &[&Path]) -> TestResult<tokio::process::Command> {
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_tern-server"));
    in_clean_environment(&mut command, home, programs)?;
    command.kill_on_drop(true);
    Ok(command)
}

/// The folder of the Git the tests run, for a [`server`] that has to find it on Windows. Elsewhere
/// it is one of the system's own programs, and a folder such as Homebrew's holds other tools too.
pub fn git_folder() -> TestResult<Option<PathBuf>> {
    if !cfg!(windows) {
        return Ok(None);
    }
    let environment = tern_server_paths::programs::process_environment();
    let git = tern_server_paths::programs::find("git", &environment).ok_or("install Git")?;
    Ok(git.parent().map(Path::to_owned))
}

/// Gives `command`, which starts `tern-server`, the environment [`server`] describes.
pub fn in_clean_environment(
    command: &mut tokio::process::Command,
    home: &Path,
    programs: &[&Path],
) -> TestResult {
    command
        .env_clear()
        .envs(clean_environment(home, programs)?)
        .env("APPDATA", home.join("AppData/Roaming"))
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        // Whatever the registry and the login shell say of `PATH`.
        .env("TERN_INSTALLED_PATH", "off")
        .env("TERN_KEYCHAIN", "off");
    Ok(())
}

/// The variable Windows' programs, Node among them, do not start without, for an otherwise empty
/// environment. There is none elsewhere.
pub fn system_root() -> Option<(OsString, OsString)> {
    let name = "SystemRoot";
    std::env::var_os(name).map(|root| (name.into(), root))
}

/// An empty scratch folder for one test, removed when the guard drops, and its canonical path.
pub fn scratch() -> std::io::Result<(tempfile::TempDir, PathBuf)> {
    let dir = tempfile::tempdir()?;
    let path = tern_server_files::canonicalize(dir.path())?;
    Ok((dir, path))
}

/// The Node a test runs: `TERN_NODE`, or the first `node` on `PATH`.
pub fn node() -> TestResult<PathBuf> {
    if let Some(node) = std::env::var_os("TERN_NODE") {
        return Ok(PathBuf::from(node));
    }
    std::env::var_os("PATH")
        .into_iter()
        .flat_map(|path| std::env::split_paths(&path).collect::<Vec<_>>())
        .map(|dir| dir.join(if cfg!(windows) { "node.exe" } else { "node" }))
        .find(|node| node.is_file())
        .ok_or_else(|| "install Node on PATH or set TERN_NODE".into())
}

/// What a stream sent: its items in order, and its exit once it ended.
#[derive(Debug, Default)]
pub struct Streamed {
    pub items: Vec<Value>,
    pub exit: Option<Value>,
}

/// Starts a streaming request.
pub async fn start_stream(
    socket: &mut Socket,
    id: u64,
    method: &str,
    payload: &Value,
) -> TestResult {
    let request = json!({ "_tag": "Request", "id": id.to_string(), "tag": method, "payload": payload, "headers": [] });
    socket
        .send(Message::text(request.to_string()))
        .await
        .map_err(|error| format!("send {method} request {id}: {error}"))?;
    Ok(())
}

/// Reads a stream's chunks, acknowledging each, until it ends, `done` holds for its items, or
/// nothing arrives for as long as [`PATIENCE`].
pub async fn collect(
    socket: &mut Socket,
    id: u64,
    streamed: &mut Streamed,
    done: impl Fn(&[Value]) -> bool,
) -> TestResult {
    read_stream(socket, id, streamed, done, PATIENCE).await
}

/// Reads on after all that a stream must send has come, for a moment, so what it sends besides
/// shows too.
pub async fn collect_more(socket: &mut Socket, id: u64, streamed: &mut Streamed) -> TestResult {
    read_stream(socket, id, streamed, |_| false, Duration::from_millis(500)).await
}

async fn read_stream(
    socket: &mut Socket,
    id: u64,
    streamed: &mut Streamed,
    done: impl Fn(&[Value]) -> bool,
    quiet: Duration,
) -> TestResult {
    let key = id.to_string();
    while streamed.exit.is_none() && !done(&streamed.items) {
        let Ok(Some(message)) = tokio::time::timeout(quiet, socket.next()).await else {
            break;
        };
        let Message::Text(text) =
            message.map_err(|error| format!("receive stream {id}: {error}"))?
        else {
            continue;
        };
        let value: Value = serde_json::from_str(&text)?;
        for message in value.as_array().cloned().unwrap_or_else(|| vec![value]) {
            match message["_tag"].as_str() {
                Some("Ping") => pong(socket).await?,
                Some("Chunk") if message["requestId"] == key.as_str() => {
                    streamed
                        .items
                        .extend(message["values"].as_array().cloned().unwrap_or_default());
                    ack(socket, &key).await?;
                }
                Some("Exit") if message["requestId"] == key.as_str() => {
                    streamed.exit = Some(message["exit"].clone());
                }
                _ => {}
            }
        }
    }
    Ok(())
}

/// A plain HTTP GET: its status and body.
pub async fn http_get(
    port: u16,
    path: &str,
    headers: &[(&str, &str)],
) -> TestResult<(u16, String)> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await?;
    let mut request =
        format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n");
    for (name, value) in headers {
        request.push_str(&format!("{name}: {value}\r\n"));
    }
    request.push_str("\r\n");
    stream.write_all(request.as_bytes()).await?;
    let mut response = Vec::new();
    tokio::time::timeout(PATIENCE, stream.read_to_end(&mut response))
        .await
        .map_err(|_| format!("HTTP GET {path} timed out"))??;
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
    Ok((status, String::from_utf8(body)?))
}

// ---- Recording ----

/// Loads recorded rows into a database, the workspace root put back.
pub fn load_rows(db: &Path, root: &Path, tables: &BTreeMap<String, Vec<Value>>) -> TestResult {
    let mut connection = Connection::open(db)?;
    let transaction = connection.transaction()?;
    for (table, rows) in tables {
        transaction.execute(&format!("DELETE FROM \"{table}\""), [])?;
        for row in rows {
            let object = row
                .as_object()
                .ok_or_else(|| format!("expected a row object in {table}"))?;
            let columns: Vec<String> = object.keys().map(|key| format!("\"{key}\"")).collect();
            let marks: Vec<String> = (1..=object.len())
                .map(|index| format!("?{index}"))
                .collect();
            use rusqlite::types::Value as SqlValue;
            let values = object
                .values()
                .map(|value| {
                    Ok(match value {
                        Value::Null => SqlValue::Null,
                        Value::Number(number) => match number.as_i64() {
                            Some(integer) => SqlValue::Integer(integer),
                            None => SqlValue::Real(
                                number
                                    .as_f64()
                                    .ok_or_else(|| format!("invalid number in {table}"))?,
                            ),
                        },
                        Value::String(text) => {
                            SqlValue::Text(paths::show(text, &root.to_string_lossy(), ROOT))
                        }
                        _ => return Err(format!("unsupported SQLite value in {table}").into()),
                    })
                })
                .collect::<TestResult<Vec<_>>>()?;
            transaction.execute(
                &format!(
                    "INSERT INTO \"{table}\" ({}) VALUES ({})",
                    columns.join(", "),
                    marks.join(", ")
                ),
                rusqlite::params_from_iter(values),
            )?;
        }
    }
    transaction.commit()?;
    Ok(())
}

/// FNV-1a over a text, with its length: what a recording keeps of an answer or a table.
pub fn digest(text: &str) -> Value {
    let hash = text.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    });
    json!({ "fnv": format!("{hash:016x}"), "bytes": text.len() })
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

/// A project script that writes `text` to `file` in its folder, in the shell a script runs in:
/// PowerShell on Windows.
pub fn writes(text: &str, file: &str) -> String {
    if cfg!(windows) {
        format!("Set-Content -Path {file} -Value {text} -NoNewline")
    } else {
        format!("printf {text} > {file}")
    }
}

/// A scratch home whose shell profiles pin `PATH`, so a server that reads its login shell's
/// `PATH` gets `path`, not the developer's.
pub fn pinned_home(home: &Path, path: &str) -> std::io::Result<()> {
    std::fs::create_dir_all(home)?;
    for profile in PROFILES {
        std::fs::write(home.join(profile), format!("export PATH='{path}'\n"))?;
    }
    Ok(())
}

/// Sends one streaming request and returns its items and its exit, acknowledging each chunk.
pub async fn call_stream(
    socket: &mut Socket,
    id: u64,
    method: &str,
    payload: &Value,
) -> TestResult<(Vec<Value>, Value)> {
    start_stream(socket, id, method, payload).await?;
    let key = id.to_string();
    let mut items = Vec::new();
    loop {
        let message = next_message(socket, id, method).await?;
        let Message::Text(text) = message else {
            continue;
        };
        let value: Value = serde_json::from_str(&text)?;
        for message in value.as_array().cloned().unwrap_or_else(|| vec![value]) {
            match message["_tag"].as_str() {
                Some("Ping") => pong(socket).await?,
                Some("Chunk") if message["requestId"] == key.as_str() => {
                    items.extend(message["values"].as_array().cloned().unwrap_or_default());
                    ack(socket, &key).await?;
                }
                Some("Exit") if message["requestId"] == key.as_str() => {
                    return Ok((items, message["exit"].clone()));
                }
                _ => {}
            }
        }
    }
}
