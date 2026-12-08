//! Own mode's pull request watches and sync against upstream's: `watch_pull_request` on `/mcp`,
//! the read that sets a watch's baseline, the wakes that checks failing, checks passing and a
//! new comment send the thread, and the merge that ends the watch and settles the thread.
//!
//! `differential` seeds a scratch upstream with a project and a thread on the Replay agent, and
//! watches acme/demo#12 on a fake GitHub (`fixtures/fake-github-watch.mjs`, behind an HTTPS
//! proxy both servers use, with a fake `gh` that hands out a token for `127.0.0.1`), from upstream
//! and from own mode on a copy of its database. Then each step changes the pull request, stops
//! upstream, copies its database to a new own-mode server, and starts both: a watch reads every
//! watched pull request as it starts, so each reads the change at once, from the same state, and
//! the harness waits until each has sent its wake and the turn it starts has ended. It compares
//! the tool's answers, the wakes and each step's link and settlement. Nothing reaches GitHub, a
//! model or the developer's logins. Run it with an installed upstream checkout, Node and OpenSSL:
//!
//! ```sh
//! TERN_UPSTREAM_DIR=<installed checkout> TERN_NODE=<node 26.13.1> TERN_HARNESS_DIR=<scratch dir> \
//!   cargo test -p tern-server --test own_pull_request_watch -- --ignored differential --nocapture
//! ```

mod harness;

use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};
use tern_server::bridge;
use tern_server::own::{self, Own};

use harness::*;

const THREAD: &str = "t-watch";
const PULL_REQUEST: &str = "https://127.0.0.1/acme/demo/pull/12";

/// `gh` as the harness's servers find it: a token for the fake host, none for others.
const FAKE_GH: &str = r#"#!/bin/sh
case "$1 $2" in
  "auth token")
    case "$4" in
      127.0.0.1) echo "fake-token-$4"; exit 0 ;;
      *) echo "no oauth token found for $4" >&2; exit 1 ;;
    esac ;;
  "auth status") echo '{"hosts":{"127.0.0.1":[{"state":"success","active":true,"host":"127.0.0.1","login":"octo","tokenSource":"keyring"}]}}'; exit 0 ;;
esac
case "$1" in
  --version) echo "gh version 2.80.0 (harness)"; exit 0 ;;
esac
exit 1
"#;

struct Fake(Child);

impl Drop for Fake {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn run_git(dir: &Path, args: &[&str]) {
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "user.name=tern",
            "-c",
            "user.email=tern@example.invalid",
            "-c",
            "init.defaultBranch=main",
        ])
        .args(args)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .output()
        .expect("git runs");
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// A repository whose `origin` is the fake host's acme/demo, on the pull request's branch.
fn repository(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    run_git(dir, &["init", "-q"]);
    run_git(dir, &["commit", "-q", "--allow-empty", "-m", "first"]);
    run_git(
        dir,
        &["remote", "add", "origin", "https://127.0.0.1/acme/demo.git"],
    );
    run_git(dir, &["update-ref", "refs/remotes/origin/main", "main"]);
    run_git(dir, &["checkout", "-q", "-b", "feature"]);
}

/// An MCP session on one server: `initialize`, then tool calls with its session id.
struct McpClient {
    port: u16,
    token: String,
    session: Option<String>,
    client: Client<hyper_util::client::legacy::connect::HttpConnector, Full<Bytes>>,
}

impl McpClient {
    fn new(port: u16, token: &str) -> Self {
        Self {
            port,
            token: token.to_owned(),
            session: None,
            client: Client::builder(TokioExecutor::new()).build_http(),
        }
    }

    async fn post(&mut self, message: &Value) -> (u16, Value) {
        let mut request = hyper::Request::post(format!("http://127.0.0.1:{}/mcp", self.port))
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream")
            .header("authorization", format!("Bearer {}", self.token));
        if let Some(session) = &self.session {
            request = request
                .header("mcp-session-id", session)
                .header("mcp-protocol-version", "2025-06-18");
        }
        let request = request
            .body(Full::new(Bytes::from(message.to_string())))
            .unwrap();
        let response = self.client.request(request).await.unwrap();
        let status = response.status().as_u16();
        if let Some(session) = response.headers().get("mcp-session-id") {
            self.session = Some(session.to_str().unwrap().to_owned());
        }
        let body = response.into_body().collect().await.unwrap().to_bytes();
        let body =
            serde_json::from_slice(&body).unwrap_or_else(|_| json!(String::from_utf8_lossy(&body)));
        (status, body)
    }

    async fn open(&mut self) {
        self.post(&json!({ "jsonrpc": "2.0", "id": 0, "method": "initialize", "params": { "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "harness", "version": "1" } } }))
            .await;
        let (status, _) = self
            .post(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }))
            .await;
        assert_eq!(status, 202, "port {}", self.port);
    }

    async fn call(&mut self, id: u64, name: &str, arguments: Value) -> Value {
        self.post(&json!({ "jsonrpc": "2.0", "id": id, "method": "tools/call", "params": { "name": name, "arguments": arguments } }))
            .await
            .1
    }
}

fn read_only(db: &Path) -> Connection {
    Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap()
}

/// What a step is compared on: the wakes sent so far, the watched link and whether the thread
/// settled.
fn view(db: &Path, root: &Path) -> Value {
    let connection = read_only(db);
    let wakes: Vec<Value> = connection
        .prepare(
            "SELECT payload_json FROM orchestration_v2_projection_messages \
             WHERE thread_id = ?1 AND message_id LIKE 'message:pr-watch:%' ORDER BY created_at, message_id",
        )
        .unwrap()
        .query_map([THREAD], |row| row.get::<_, String>(0))
        .unwrap()
        .map(|payload| {
            let payload: Value = serde_json::from_str(&payload.unwrap()).unwrap();
            json!({
                "text": payload["text"],
                "notification": payload["notification"],
                "createdBy": payload["createdBy"],
                "creationSource": payload["creationSource"],
            })
        })
        .collect();
    let thread: Value = connection
        .query_row(
            "SELECT payload_json FROM orchestration_v2_projection_threads WHERE thread_id = ?1",
            [THREAD],
            |row| row.get::<_, String>(0),
        )
        .map(|payload| serde_json::from_str(&payload).unwrap())
        .unwrap();
    let links: Vec<Value> = thread["pullRequests"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .map(|mut link| {
            if let Some(snapshot) = link.get_mut("snapshot").and_then(Value::as_object_mut) {
                snapshot.shift_remove("syncedAt");
            }
            link
        })
        .collect();
    // Upstream's wakes name T3 Code where tern's name tern, as the packed bridge's do.
    let wakes: Vec<Value> = wakes
        .into_iter()
        .map(|wake| serde_json::from_str(&wake.to_string().replace("T3 Code", "tern")).unwrap())
        .collect();
    normalize_value(
        &json!({
            "wakes": wakes,
            "links": links,
            "settled": !thread["settledAt"].is_null(),
            "settledOverride": thread["settledOverride"],
        }),
        root,
    )
}

/// Polls `condition` on the database until it holds.
async fn until(db: &Path, what: &str, condition: impl Fn(&Connection) -> bool) {
    let started = Instant::now();
    loop {
        if let Ok(connection) = Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_ONLY)
            && condition(&connection)
        {
            return;
        }
        assert!(
            started.elapsed() < Duration::from_secs(90),
            "{} never {what}",
            db.display()
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

fn count(connection: &Connection, sql: &str) -> i64 {
    connection
        .query_row(sql, [THREAD], |row| row.get(0))
        .unwrap_or(0)
}

fn wakes(connection: &Connection) -> i64 {
    count(
        connection,
        "SELECT COUNT(*) FROM orchestration_v2_projection_messages \
         WHERE thread_id = ?1 AND message_id LIKE 'message:pr-watch:%'",
    )
}

/// Whether the thread's runs ended and no effect of them is left.
fn quiet(connection: &Connection) -> bool {
    count(
        connection,
        "SELECT COUNT(*) FROM orchestration_v2_projection_runs \
         WHERE thread_id = ?1 AND status IN ('preparing', 'queued', 'starting', 'running')",
    ) == 0
        && count(
            connection,
            "SELECT COUNT(*) FROM orchestration_v2_effect_outbox \
             WHERE thread_id = ?1 AND status IN ('pending', 'running')",
        ) == 0
}

/// The watched link's field `key`, as the thread holds it.
fn link_field(connection: &Connection, key: &str) -> Value {
    connection
        .query_row(
            "SELECT payload_json FROM orchestration_v2_projection_threads WHERE thread_id = ?1",
            [THREAD],
            |row| row.get::<_, String>(0),
        )
        .ok()
        .and_then(|payload| serde_json::from_str::<Value>(&payload).ok())
        .map(|thread| thread["pullRequests"][0][key].clone())
        .unwrap_or(Value::Null)
}

fn settled(connection: &Connection) -> bool {
    count(
        connection,
        "SELECT COUNT(*) FROM orchestration_v2_projection_threads \
         WHERE thread_id = ?1 AND json_extract(payload_json, '$.settledAt') IS NOT NULL",
    ) == 1
}

/// The bridge own mode runs: from source, with the scratch home and the same environment as the
/// scratch upstream.
fn bridge_command(
    node: &Path,
    checkout: &Path,
    scratch: &Path,
    env: &[(&str, String)],
) -> bridge::Command {
    let home = scratch.join("bridge-home");
    let tmp = scratch.join("bridge-tmp");
    std::fs::create_dir_all(&tmp).unwrap();
    pin_profiles(&home, &env[0].1);
    let mut command = own::source_bridge(node, checkout)
        .env("HOME", &home)
        .env("SHELL", login_shell())
        .env("TMPDIR", &tmp);
    for (name, value) in env {
        command = command.env(name, value);
    }
    command.clear_env = true;
    command
}

/// Shell profiles in `home` that keep `PATH` to `path`, so a login shell finds only the fakes.
fn pin_profiles(home: &Path, path: &str) {
    std::fs::create_dir_all(home).unwrap();
    for profile in [
        ".zshenv",
        ".zprofile",
        ".zshrc",
        ".zlogin",
        ".bash_profile",
        ".bashrc",
        ".profile",
    ] {
        std::fs::write(home.join(profile), format!("export PATH='{path}'\n")).unwrap();
    }
}

/// Own mode on a copy of upstream's database, signing key and settings, started as
/// `tern-server` starts it: the bridge, recovery, settlement and the pull request reactors.
async fn own_from(
    upstream_base: &Path,
    base: &Path,
    bridge: bridge::Command,
    github: Option<own::source_control::github::Client>,
) -> (Arc<Own>, u16, String) {
    copy_database(
        &upstream_base.join("userdata/statev2.sqlite"),
        &base.join("userdata"),
    );
    for file in ["secrets/server-signing-key.bin", "environment-id"] {
        let to = base.join("userdata").join(file);
        std::fs::create_dir_all(to.parent().unwrap()).unwrap();
        std::fs::copy(upstream_base.join("userdata").join(file), to).unwrap();
    }
    if let Some(settings) = settings_text(upstream_base) {
        std::fs::write(base.join("userdata/settings.json"), settings).unwrap();
    }
    let (own, address) = start_own(base).await;
    if let Some(client) = github {
        own.source_control.enable_github(client);
    }
    own.attach_bridge(bridge);
    own.recover(own::turns::recovery::Trigger::Startup).await;
    own.settle_threads_automatically();
    own.follow_pull_requests();
    let port = address
        .trim_start_matches("ws://127.0.0.1:")
        .split('/')
        .next()
        .unwrap()
        .parse()
        .unwrap();
    (own, port, address)
}

fn control(port: u16, change: &Value) {
    let mut stream = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    let body = change.to_string();
    use std::io::{Read, Write};
    write!(
        stream,
        "POST / HTTP/1.0\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).unwrap();
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs an installed upstream checkout, Node and OpenSSL; see the file's comment"]
async fn differential() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(std::env::var("RUST_LOG").unwrap_or_else(|_| "warn".to_owned()))
        .with_writer(std::io::stderr)
        .try_init();
    let checkout = PathBuf::from(std::env::var("TERN_UPSTREAM_DIR").expect("TERN_UPSTREAM_DIR"));
    let node = PathBuf::from(std::env::var("TERN_NODE").expect("TERN_NODE"));
    let scratch = scratch_dir();
    let tls = scratch.join("tls");
    certificates(&tls);
    let bin = scratch.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(bin.join("gh"), FAKE_GH).unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(bin.join("gh"), std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let (api_port, proxy_port, control_port) = (free_port(), free_port(), free_port());
    let fake = Fake(
        Command::new(&node)
            .arg(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/fake-github-watch.mjs"
            ))
            .args([
                api_port.to_string(),
                proxy_port.to_string(),
                control_port.to_string(),
            ])
            .arg(tls.join("cert.pem"))
            .arg(tls.join("key.pem"))
            .arg(scratch.join("github.log"))
            .spawn()
            .unwrap(),
    );
    for _ in 0..100 {
        if std::net::TcpStream::connect(("127.0.0.1", control_port)).is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let path = format!(
        "{}:{}:/usr/bin:/bin",
        bin.display(),
        node.parent().unwrap().display()
    );
    let env = vec![
        ("PATH", path.clone()),
        (
            "NODE_EXTRA_CA_CERTS",
            tls.join("ca.pem").to_string_lossy().into_owned(),
        ),
        ("NODE_USE_ENV_PROXY", "1".to_owned()),
        ("HTTPS_PROXY", format!("http://127.0.0.1:{proxy_port}")),
        ("NO_PROXY", String::new()),
    ];
    let mut upstream_env = env.clone();
    upstream_env.push(("SHELL", login_shell().to_owned()));

    let root = scratch.join("workspace");
    repository(&root.join("demo"));
    pin_profiles(&scratch.join("upstream-home"), &path);
    let userdata = scratch.join("upstream/userdata");
    std::fs::create_dir_all(&userdata).unwrap();
    std::fs::write(
        userdata.join("settings.json"),
        replay::settings(&node, &checkout).to_string(),
    )
    .unwrap();
    let mut upstream = start_upstream_with(&checkout, &node, &scratch, &upstream_env);
    let upstream_base = upstream.base_dir.clone();
    let upstream_db = upstream_base.join("userdata/statev2.sqlite");
    {
        let mut socket = connect(
            &format!(
                "ws://127.0.0.1:{}/ws?orchestrationProtocol=2",
                upstream.port
            ),
            &upstream.token,
        )
        .await;
        let project = json!({ "type": "project.create", "commandId": "s-p", "projectId": "p-main", "title": "Demo", "workspaceRoot": root.join("demo") });
        let exit = call(&mut socket, 1, "projects.mutate", &project).await;
        assert_eq!(exit["_tag"], "Success", "{exit}");
        let exit = call(
            &mut socket,
            2,
            "orchestration.dispatchCommand",
            // Within an MCP client session's modes, so its tools may act on the thread.
            &{
                let mut create = replay::create_thread(THREAD, "default");
                create["runtimeMode"] = json!("approval-required");
                create
            },
        )
        .await;
        assert_eq!(exit["_tag"], "Success", "{exit}");
    }
    let output = Command::new(&node)
        .current_dir(&checkout)
        .env("HOME", scratch.join("upstream-home"))
        .env("PATH", &path)
        .env_remove("T3CODE_HOME")
        .args([
            "apps/server/src/bin.ts",
            "auth",
            "session",
            "issue",
            "--subject",
            "mcp-client",
            "--token-only",
            "--base-dir",
        ])
        .arg(&upstream_base)
        .output()
        .unwrap();
    assert!(output.status.success(), "an MCP client session is issued");
    let token = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(str::trim)
        .rfind(|line| line.starts_with("ey"))
        .expect("a session token")
        .to_owned();

    let bridge = || bridge_command(&node, &checkout, &scratch, &env);
    let github_home = scratch.join("github-client-home");
    std::fs::create_dir(&github_home).unwrap();
    let github = || Some(fake_github_client(&github_home, &tls, &path, proxy_port));
    let (mut own, own_port, own_address) =
        own_from(&upstream_base, &scratch.join("own-0"), bridge(), github()).await;
    let mut differences = Vec::new();

    // The watch: both link the pull request and read its baseline, with its checks running.
    let watch = json!({ "threadId": THREAD, "url": PULL_REQUEST });
    let mut answers = Vec::new();
    for port in [upstream.port, own_port] {
        let mut client = McpClient::new(port, &token);
        client.open().await;
        answers.push(normalize_value(
            &client.call(1, "watch_pull_request", watch.clone()).await,
            &root,
        ));
    }
    if answers[0] != answers[1] {
        differences.push(format!(
            "watch_pull_request: upstream {} own {}",
            answers[0], answers[1]
        ));
    }
    let baseline = |connection: &Connection| {
        !link_field(connection, "snapshot").is_null()
            && count(
                connection,
                "SELECT COUNT(*) FROM orchestration_events WHERE stream_id = ?1 \
                 AND command_id LIKE 'server:pr-watch:%'",
            ) > 0
    };
    until(&upstream_db, "read the watch's baseline", baseline).await;
    until(own.db.path(), "read the watch's baseline", baseline).await;
    let (upstream_view, own_view) = (view(&upstream_db, &root), view(own.db.path(), &root));
    if upstream_view != own_view {
        differences.push(format!(
            "after the watch: upstream {upstream_view} own {own_view}"
        ));
        eprintln!("{}", differences.last().unwrap());
    }
    // The wakes' turns then run without asking: the Replay agent asks in approval-required.
    let full_access = json!({ "type": "thread.runtime-mode.set", "commandId": "s-full-access", "threadId": THREAD, "runtimeMode": "full-access" });
    for address in [
        format!(
            "ws://127.0.0.1:{}/ws?orchestrationProtocol=2#{}",
            upstream.port, upstream.token
        ),
        own_address,
    ] {
        let mut socket = open(&address).await;
        let exit = call(
            &mut socket,
            1,
            "orchestration.dispatchCommand",
            &full_access,
        )
        .await;
        assert_eq!(exit["_tag"], "Success", "{exit}");
    }

    let steps = [
        ("checks fail", json!({ "checks": "failed" })),
        ("checks pass", json!({ "checks": "passed" })),
        ("a comment", json!({ "comment": "Please rename the flag." })),
        ("the merge", json!({ "merge": true })),
    ];
    for (index, (step, change)) in steps.iter().enumerate() {
        let before = wakes(&read_only(&upstream_db));
        let watch_before = link_field(&read_only(&upstream_db), "watch");
        // Stopped first, so the change reaches only the servers started after it.
        drop(upstream);
        control(control_port, change);
        let base = scratch.join(format!("own-{}", index + 1));
        let (next_own, _, _) = own_from(&upstream_base, &base, bridge(), github()).await;
        own = next_own;
        upstream = start_upstream_with(&checkout, &node, &scratch, &upstream_env);
        let merge = change["merge"] == true;
        let done = |connection: &Connection| {
            // A change either wakes the thread or is recorded in the watch without a wake.
            (wakes(connection) > before || link_field(connection, "watch") != watch_before)
                && quiet(connection)
                && (!merge || (link_field(connection, "watch").is_null() && settled(connection)))
        };
        until(&upstream_db, &format!("read {step}"), done).await;
        until(own.db.path(), &format!("read {step}"), done).await;
        let (upstream_view, own_view) = (view(&upstream_db, &root), view(own.db.path(), &root));
        eprintln!(
            "after {step}: {} wakes, watching {}, settled {}",
            upstream_view["wakes"].as_array().map_or(0, Vec::len),
            !upstream_view["links"][0]["watch"].is_null(),
            upstream_view["settled"]
        );
        if upstream_view != own_view {
            differences.push(format!(
                "after {step}: upstream {upstream_view} own {own_view}"
            ));
            eprintln!("DIFFERENCE {}", differences.last().unwrap());
        }
    }
    drop(upstream);
    for difference in &differences {
        eprintln!("  {difference}");
    }
    assert!(differences.is_empty(), "{} differences", differences.len());

    // The native watch needs the thread and cursor even when its first page is all minimized.
    control(control_port, &json!({ "hiddenReviewPage": true }));
    let mut input = json!({ "projectId": "p-main", "repository": "acme/demo", "number": 12 });
    let activity = own
        .source_control
        .read_pull_request(&own.db, "activity", input.clone(), Value::Null)
        .await
        .unwrap()
        .unwrap();
    let thread = &activity["reviewThreads"][0];
    assert_eq!(thread["id"], "hidden-first-page", "{activity}");
    assert_eq!(thread["comments"], json!([]));
    assert_eq!(thread["commentCount"], 1);
    assert_eq!(thread["nextCommentsCursor"], "review-tail");
    input["threadId"] = thread["id"].clone();
    input["cursor"] = thread["nextCommentsCursor"].clone();
    let tail = own
        .source_control
        .read_pull_request(&own.db, "threadComments", input, Value::Null)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(tail["comments"][0]["id"], "visible-reply", "{tail}");
    assert_eq!(tail["nextCursor"], Value::Null);
    drop(fake);
}
