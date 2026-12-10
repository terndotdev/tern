//! Own mode's thread tools against upstream's (PRs 19a and 19b): the launches and messages only
//! agents send, and the tools themselves on `/mcp`, compared table by table once every run
//! settled and answer by answer.
//!
//! `differential` seeds a scratch upstream whose only provider is the Replay agent with a project
//! in a Git repository that has an `origin`, an empty thread, an idle one, one for a running turn,
//! one that ran a turn (left alone after the seed, as its provider session lives on only
//! upstream) and one in Full access, issues an MCP client session, copies its database to own
//! mode, and runs the same script through both:
//!
//! - over the RPC socket, the launch shapes own mode refused before 19a: one without a thread id,
//!   one whose first message has no id, and one that reuses the empty thread (again, then
//!   refused for a used thread and without a thread id);
//! - on `/mcp`, with the client session: `t3_thread_launch` into the project's folder, into a new
//!   worktree from `origin/main` on a named branch (whose setup script an agent below Full access
//!   does not run) and onto a base that resolves to nothing; `t3_thread_send` to an idle thread
//!   and to one whose turn waits on an approval, then `t3_thread_wait`; `t3_thread_organize`
//!   settling, unsettling, pinning and unpinning; a send and a settle refused for the thread above
//!   the client's modes; and `t3_thread_list` and `t3_thread_read` over what the script made.
//!
//! Upstream's worktree and branch are removed before own mode makes its own, and both servers'
//! homes read the same in the comparison. Run it with an installed upstream checkout and Node:
//!
//! ```sh
//! TERN_UPSTREAM_DIR=<installed checkout> TERN_NODE=<node 26.13.1> TERN_HARNESS_DIR=<scratch dir> \
//!   T3CODE_PROVIDER_COMMIT_BATCHING=false \
//!   cargo test -p tern-server --test own_agent_threads -- --ignored differential --nocapture
//! ```

mod harness;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use rusqlite::Connection;
use serde_json::{Value, json};
use tern_server::bridge;
use tern_server::own::Own;

use harness::replay::*;
use harness::*;

const LAUNCH: &str = "orchestration.launchThread";
const DISPATCH: &str = "orchestration.dispatchCommand";

/// Values that differ between two runs of one turn: how long a plan step took.
static DURATION: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| regex::Regex::new(r#"(\\?"durationMs\\?":)\d+"#).unwrap());

/// A thread's link. Upstream gives an outside MCP client a link into its hosted web app, which tern
/// does not have, so own mode gives the thread link an agent in a thread gets.
static LINK: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| regex::Regex::new(r#""link":"[^"]*""#).unwrap());

/// Checkpoint refs name a hash of the thread id, which holds an allocated thread id's random part.
static CHECKPOINT_REF: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
    regex::Regex::new(r"(refs/t3/orchestration-v2/checkpoints/)[A-Za-z0-9_-]+").unwrap()
});

fn query(db: &Path, sql: &str) -> i64 {
    Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        .and_then(|connection| connection.query_row(sql, [], |row| row.get(0)))
        .unwrap_or(0)
}

/// Waits until `sql` counts something.
async fn until(db: &Path, what: &str, sql: &str) {
    let started = Instant::now();
    while query(db, sql) == 0 {
        assert!(
            started.elapsed() < Duration::from_secs(120),
            "never had {what}"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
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
               WHERE status IN ('preparing', 'starting', 'running')) \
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

fn rows(db: &Path, sql: &str) -> Vec<Value> {
    let connection =
        Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let mut statement = connection.prepare(sql).unwrap();
    statement
        .query_map([], |row| row.get::<_, String>(0))
        .unwrap()
        .map(|text| serde_json::from_str(&text.unwrap()).unwrap_or(Value::Null))
        .collect()
}

/// An MCP session on one server.
struct McpClient {
    port: u16,
    token: String,
    session: Option<String>,
    client: Client<hyper_util::client::legacy::connect::HttpConnector, Full<Bytes>>,
}

impl McpClient {
    async fn post(&mut self, message: &Value) -> Value {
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
        if let Some(session) = response.headers().get("mcp-session-id") {
            self.session = Some(session.to_str().unwrap().to_owned());
        }
        let body = response.into_body().collect().await.unwrap().to_bytes();
        serde_json::from_slice(&body).unwrap_or(Value::Null)
    }

    async fn open(port: u16, token: &str) -> Self {
        let mut client = Self {
            port,
            token: token.to_owned(),
            session: None,
            client: Client::builder(TokioExecutor::new()).build_http(),
        };
        client
            .post(&json!({ "jsonrpc": "2.0", "id": 0, "method": "initialize", "params": { "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "harness", "version": "1" } } }))
            .await;
        client
            .post(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }))
            .await;
        client
    }

    /// A tool's answer: what it returned, or its failure.
    async fn call(&mut self, name: &str, arguments: Value) -> Value {
        let answer = self
            .post(&json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": name, "arguments": arguments } }))
            .await;
        match &answer["result"] {
            Value::Null => json!({ "rpcError": answer["error"] }),
            result if result["isError"] == true => match &result["structuredContent"] {
                Value::Null => json!({ "failure": result["content"] }),
                failure => json!({ "failure": failure }),
            },
            result => json!({ "ok": result["structuredContent"] }),
        }
    }
}

/// The RPC launches both servers take: the shapes only agents sent before, over the socket.
async fn socket_launches(address: &str, db: &Path) -> Vec<Value> {
    let mut socket = open(address).await;
    let launch = |command: &str, thread: Option<&str>, message: Option<&str>| {
        let mut input = json!({
            "commandId": command,
            "projectId": "p-main",
            "title": format!("Launch {command}"),
            "generateTitle": false,
            "modelSelection": { "instanceId": "devReplay", "model": "multi-turn" },
            "runtimeMode": "approval-required",
            "interactionMode": "default",
            "workspaceStrategy": { "type": "root" },
            "initialMessage": { "text": format!("First message of {command}"), "attachments": [] },
        });
        if let Some(thread) = thread {
            input["threadId"] = json!(thread);
        }
        if let Some(message) = message {
            input["initialMessage"]["messageId"] = json!(message);
        }
        input
    };
    let mut replies = Vec::new();
    let steps = [
        ("no thread id", launch("c-noid", None, Some("m-noid"))),
        ("no message id", launch("c-nomsg", Some("t-nomsg"), None)),
        ("reuse", {
            let mut input = launch("c-reuse", Some("t-empty"), Some("m-reuse"));
            input["reuseExistingThread"] = json!(true);
            input
        }),
        ("reuse again", {
            let mut input = launch("c-reuse", Some("t-empty"), Some("m-reuse"));
            input["reuseExistingThread"] = json!(true);
            input
        }),
        ("reuse a used thread", {
            let mut input = launch("c-reuse-used", Some("t-used"), Some("m-reuse-used"));
            input["reuseExistingThread"] = json!(true);
            input
        }),
        ("reuse without a thread id", {
            let mut input = launch("c-reuse-noid", None, Some("m-reuse-noid"));
            input["reuseExistingThread"] = json!(true);
            input
        }),
    ];
    for (index, (step, input)) in steps.into_iter().enumerate() {
        let mut exit = call(&mut socket, index as u64 + 10, LAUNCH, &input).await;
        // The projection's run moves on while the answer is read.
        exit["value"]["projection"] = json!("<projection>");
        replies.push(json!({ "step": step, "exit": exit }));
        quiet(db).await;
    }
    replies
}

/// A turn on `t-run` that is still running: the Replay showcase waits for its edit's approval.
async fn running_turn(address: &str, db: &Path) {
    let mut socket = open(address).await;
    let exit = call(&mut socket, 1, DISPATCH, &message("t-run", 0)).await;
    assert_eq!(exit["_tag"], "Success", "{exit}");
    until(
        db,
        "the edit's approval request",
        "SELECT COUNT(*) FROM orchestration_v2_projection_runtime_requests r \
         WHERE thread_id = 't-run' AND resolved_at IS NULL \
         AND EXISTS (SELECT 1 FROM orchestration_v2_projection_turn_items i \
           WHERE i.thread_id = r.thread_id AND i.status = 'waiting' \
           AND json_extract(i.payload_json, '$.requestId') = r.runtime_request_id)",
    )
    .await;
}

/// Approves every edit `t-run`'s turns ask for (the showcase asks once per turn), until none of
/// its runs is under way.
async fn approve(address: &str, db: &Path) {
    let mut socket = open(address).await;
    let started = Instant::now();
    let mut approved = 0;
    loop {
        // The request's card lands after the request, and only with it the turn holds still.
        let open_request = rows(
            db,
            "SELECT json_quote(runtime_request_id) FROM orchestration_v2_projection_runtime_requests r \
             WHERE thread_id = 't-run' AND resolved_at IS NULL \
             AND EXISTS (SELECT 1 FROM orchestration_v2_projection_turn_items i \
               WHERE i.thread_id = r.thread_id AND i.status = 'waiting' \
               AND json_extract(i.payload_json, '$.requestId') = r.runtime_request_id)",
        )
        .into_iter()
        .next();
        if let Some(request) = open_request {
            approved += 1;
            let respond = json!({
                "type": "runtime-request.respond",
                "commandId": format!("s-approve-{approved}"),
                "threadId": "t-run",
                "requestId": request,
                "decision": "accept",
            });
            let exit = call(&mut socket, approved, DISPATCH, &respond).await;
            assert_eq!(exit["_tag"], "Success", "{exit}");
        } else if query(
            db,
            "SELECT COUNT(*) FROM orchestration_v2_projection_runs WHERE thread_id = 't-run' \
             AND status IN ('preparing', 'queued', 'starting', 'running', 'waiting')",
        ) == 0
        {
            return;
        }
        assert!(
            started.elapsed() < Duration::from_secs(180),
            "t-run did not end"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

const REPLAY: &str = r#"{ "instanceId": "devReplay", "model": "multi-turn" }"#;

/// The thread tools on one server's `/mcp`, with the MCP client session: each step's answer.
async fn tool_script(port: u16, token: &str, address: &str, db: &Path) -> Vec<Value> {
    let mut client = McpClient::open(port, token).await;
    let model: Value = serde_json::from_str(REPLAY).unwrap();
    let mut replies = Vec::new();
    let launches = [
        (
            "launch root",
            json!({ "projectId": "p-main", "title": "Agent root", "message": "Work in the folder", "modelSelection": model, "runtimeMode": "approval-required", "workspaceStrategy": { "type": "root" }, "clientRequestId": "agent-root" }),
        ),
        (
            "launch worktree",
            json!({ "projectId": "p-main", "title": "Agent worktree", "message": "Work in a worktree", "modelSelection": model, "runtimeMode": "approval-required", "workspaceStrategy": { "type": "worktree", "baseRef": "main", "startFromOrigin": true, "branch": "agent/feature" }, "clientRequestId": "agent-worktree" }),
        ),
        (
            "launch onto a missing base",
            json!({ "projectId": "p-main", "title": "Agent nowhere", "message": "Work nowhere", "modelSelection": model, "runtimeMode": "approval-required", "workspaceStrategy": { "type": "worktree", "baseRef": "no-such-base" }, "clientRequestId": "agent-nowhere" }),
        ),
    ];
    let mut root_thread = Value::Null;
    for (step, arguments) in launches {
        let reply = client.call("t3_thread_launch", arguments).await;
        if step == "launch root" {
            root_thread = reply["ok"]["threadId"].clone();
        }
        quiet(db).await;
        replies.push(json!({ "step": step, "exit": reply }));
    }

    let reply = client
        .call(
            "t3_thread_send",
            json!({ "threadId": "t-idle", "message": "An agent writes", "clientRequestId": "send-idle" }),
        )
        .await;
    quiet(db).await;
    replies.push(json!({ "step": "send idle", "exit": reply }));

    running_turn(address, db).await;
    let reply = client
        .call(
            "t3_thread_send",
            json!({ "threadId": "t-run", "message": "An agent joins", "clientRequestId": "send-running" }),
        )
        .await;
    replies.push(json!({ "step": "send running", "exit": reply }));
    approve(address, db).await;
    let reply = client
        .call(
            "t3_thread_wait",
            json!({ "threadId": "t-run", "timeoutMs": 45000 }),
        )
        .await;
    quiet(db).await;
    replies.push(json!({ "step": "wait", "exit": reply }));

    let organize = [
        ("settle", "t-idle", "settle"),
        ("unsettle", "t-idle", "unsettle"),
        ("pin", "t-idle", "pin"),
        ("unpin", "t-idle", "unpin"),
        ("settle above the limit", "t-full", "settle"),
    ];
    for (step, thread, action) in organize {
        let reply = client
            .call(
                "t3_thread_organize",
                json!({ "threadId": thread, "action": action }),
            )
            .await;
        quiet(db).await;
        replies.push(json!({ "step": step, "exit": reply }));
    }
    let reply = client
        .call(
            "t3_thread_send",
            json!({ "threadId": "t-full", "message": "Above the limit", "clientRequestId": "send-full" }),
        )
        .await;
    replies.push(json!({ "step": "send above the limit", "exit": reply }));

    let reads = [
        (
            "list",
            "t3_thread_list",
            json!({ "projectId": "p-main", "limit": 20 }),
        ),
        (
            "list every project, settled or not",
            "t3_thread_list",
            json!({ "allProjects": true, "settled": false, "includeSubagents": false }),
        ),
        (
            "list live",
            "t3_thread_list",
            json!({ "projectId": "p-main", "statuses": ["running", "waiting"] }),
        ),
        (
            "read idle",
            "t3_thread_read",
            json!({ "threadId": "t-idle" }),
        ),
        (
            "read idle's activity from the start",
            "t3_thread_read",
            json!({ "threadId": "t-idle", "view": "activity", "afterPosition": -1, "limit": 4 }),
        ),
        (
            "read the running thread",
            "t3_thread_read",
            json!({ "threadId": "t-run", "view": "activity", "runLimit": 2 }),
        ),
        (
            "read the launched thread",
            "t3_thread_read",
            json!({ "threadId": root_thread, "maxCharsPerItem": 40 }),
        ),
        (
            "read a missing thread",
            "t3_thread_read",
            json!({ "threadId": "t-missing" }),
        ),
    ];
    for (step, tool, arguments) in reads {
        let reply = client.call(tool, arguments).await;
        replies.push(json!({ "step": step, "exit": reply }));
    }
    replies
}

fn bridge_command(node: &Path, scratch: &Path) -> bridge::Command {
    let home = scratch.join("bridge-home");
    let tmp = scratch.join("bridge-tmp");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&tmp).unwrap();
    let path = format!("{}:/usr/bin:/bin", node.parent().unwrap().display());
    let mut command = source_bridge(node)
        .env("HOME", &home)
        .env("PATH", path)
        .env("TMPDIR", &tmp);
    command.clear_env = true;
    command
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs an installed upstream checkout and Node; see the file's comment"]
async fn differential() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(std::env::var("RUST_LOG").unwrap_or_else(|_| "warn".to_owned()))
        .with_writer(std::io::stderr)
        .try_init();
    let checkout = PathBuf::from(std::env::var("TERN_UPSTREAM_DIR").expect("TERN_UPSTREAM_DIR"));
    let node = PathBuf::from(std::env::var("TERN_NODE").expect("TERN_NODE"));
    let scratch = scratch_dir();
    let root = scratch.join("workspace");
    let repository = root.join("main");
    harness::repository(&repository);
    std::fs::write(repository.join("README.md"), "tern\n").unwrap();
    harness::git(&repository, &["add", "."]);
    harness::git(&repository, &["commit", "-qm", "first"]);
    let origin = root.join("origin.git");
    harness::git(&root, &["init", "-q", "--bare", origin.to_str().unwrap()]);
    harness::git(
        &repository,
        &["remote", "add", "origin", origin.to_str().unwrap()],
    );
    harness::git(&repository, &["push", "-q", "origin", "main"]);

    let userdata = scratch.join("upstream/userdata");
    std::fs::create_dir_all(&userdata).unwrap();
    let mut settings = settings(&node, &checkout);
    settings["responseStreamingMode"] = json!("turn");
    std::fs::write(userdata.join("settings.json"), settings.to_string()).unwrap();
    let upstream = start_upstream(&checkout, &node, &scratch);
    let upstream_db = upstream.base_dir.join("userdata/statev2.sqlite");
    let upstream_address = format!(
        "ws://127.0.0.1:{}/ws?orchestrationProtocol=2#{}",
        upstream.port, upstream.token
    );
    let mut socket = open(&upstream_address).await;
    let project = json!({ "type": "project.create", "commandId": "s-p-main", "projectId": "p-main", "title": "Main", "workspaceRoot": repository });
    assert_eq!(
        call(&mut socket, 1, "projects.mutate", &project).await["_tag"],
        "Success"
    );
    // An MCP client session acts within approval-required/default, so `t-full` is above it.
    for (id, thread, scenario, mode) in [
        (2, "t-empty", "multi-turn", "approval-required"),
        (3, "t-idle", "multi-turn", "approval-required"),
        (4, "t-run", "showcase", "approval-required"),
        (5, "t-used", "multi-turn", "approval-required"),
        (7, "t-full", "multi-turn", "full-access"),
    ] {
        let mut create = create_thread(thread, scenario);
        create["runtimeMode"] = json!(mode);
        assert_eq!(
            call(&mut socket, id, DISPATCH, &create).await["_tag"],
            "Success"
        );
    }
    assert_eq!(
        call(&mut socket, 6, DISPATCH, &message("t-used", 0)).await["_tag"],
        "Success"
    );
    quiet(&upstream_db).await;
    drop(socket);
    // A project copied from T3 Code carries its setup script; an agent below Full access does not
    // run it.
    Connection::open(&upstream_db)
        .unwrap()
        .execute(
            "UPDATE projection_projects SET scripts_json = ?1 WHERE project_id = 'p-main'",
            [json!([{ "id": "setup", "name": "Setup", "command": "printf ran > setup.txt", "icon": "configure", "runOnWorktreeCreate": true, "async": false }]).to_string()],
        )
        .unwrap();
    let output = Command::new(&node)
        .current_dir(&checkout)
        .env("HOME", scratch.join("upstream-home"))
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
        .arg(&upstream.base_dir)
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
    tokio::time::sleep(Duration::from_secs(1)).await;

    let own_base = scratch.join("own");
    harness::copy_database(&upstream_db, &own_base.join("userdata"));
    // The client session's signature and its threads' links read the same on both.
    for file in ["secrets/server-signing-key.bin", "environment-id"] {
        let to = own_base.join("userdata").join(file);
        std::fs::create_dir_all(to.parent().unwrap()).unwrap();
        std::fs::copy(upstream.base_dir.join("userdata").join(file), to).unwrap();
    }
    std::fs::write(
        own_base.join("userdata/settings.json"),
        settings_text(&upstream.base_dir).unwrap(),
    )
    .unwrap();
    let (own, own_address): (Arc<Own>, String) = start_own(&own_base).await;
    own.attach_bridge(bridge_command(&node, &scratch));

    let mut upstream_replies = socket_launches(&upstream_address, &upstream_db).await;
    upstream_replies
        .extend(tool_script(upstream.port, &token, &upstream_address, &upstream_db).await);
    // Upstream's worktree and branch go, so own mode makes its own.
    let worktree: Option<String> = rows(
        &upstream_db,
        "SELECT json_quote(json_extract(payload_json, '$.worktreePath')) FROM orchestration_v2_projection_threads \
         WHERE json_extract(payload_json, '$.branch') = 'agent/feature'",
    )
    .into_iter()
    .next()
    .and_then(|path| path.as_str().map(str::to_owned));
    let upstream_worktree = worktree.clone().expect("upstream made the worktree");
    let ran_setup = Path::new(&upstream_worktree).join("setup.txt").exists();
    harness::git(
        &repository,
        &["worktree", "remove", "--force", &upstream_worktree],
    );
    harness::git(&repository, &["branch", "-D", "agent/feature"]);

    let own_port: u16 = own_address
        .trim_start_matches("ws://127.0.0.1:")
        .split('/')
        .next()
        .unwrap()
        .parse()
        .unwrap();
    let mut own_replies = socket_launches(&own_address, own.db.path()).await;
    own_replies.extend(tool_script(own_port, &token, &own_address, own.db.path()).await);

    let own_worktree: Option<String> = rows(
        own.db.path(),
        "SELECT json_quote(json_extract(payload_json, '$.worktreePath')) FROM orchestration_v2_projection_threads \
         WHERE json_extract(payload_json, '$.branch') = 'agent/feature'",
    )
    .into_iter()
    .next()
    .and_then(|path| path.as_str().map(str::to_owned));
    let mut differences = Vec::new();
    let Some(own_worktree) = own_worktree else {
        panic!("own mode made no worktree: {}", json!(own_replies));
    };
    if Path::new(&own_worktree).join("setup.txt").exists() != ran_setup {
        differences.push(format!("the setup script ran upstream: {ran_setup}"));
    }
    let comparable_dump = |db: &Path, worktree: &str| -> BTreeMap<String, Vec<String>> {
        // The dump has the path normalized already.
        let worktree = normalize(worktree, &root);
        dump(db, &root, None)
            .into_iter()
            .filter(|(table, _)| !RUNTIME_TABLES.contains(&table.as_str()))
            .map(|(table, rows)| {
                let mut rows: Vec<String> = rows
                    .iter()
                    .filter(|row| !row.contains(r#""projection_name":"event-log-prune-mark""#))
                    .map(|row| {
                        let row = row.replace(&worktree, "<worktree>");
                        let row = DURATION.replace_all(&row, "${1}<ms>");
                        if row.contains("thread:project:p-main:<uuid>") {
                            CHECKPOINT_REF
                                .replace_all(&row, "${1}<thread>")
                                .into_owned()
                        } else {
                            row.into_owned()
                        }
                    })
                    .collect();
                rows.sort();
                (table, rows)
            })
            .collect()
    };
    differences.extend(table_differences(
        &comparable_dump(&upstream_db, &upstream_worktree),
        &comparable_dump(own.db.path(), &own_worktree),
    ));
    let normalized = |replies: &[Value], worktree: &str| -> Vec<Value> {
        let worktree = normalize(worktree, &root);
        replies
            .iter()
            .map(|reply| {
                let text = normalize(&reply.to_string(), &root).replace(&worktree, "<worktree>");
                serde_json::from_str(&LINK.replace_all(&text, r#""link":"<link>""#)).unwrap()
            })
            .collect()
    };
    let (upstream_replies, own_replies) = (
        normalized(&upstream_replies, &upstream_worktree),
        normalized(&own_replies, &own_worktree),
    );
    eprintln!("own mode's answers: {}", json!(own_replies));
    if upstream_replies.len() != own_replies.len() {
        differences.push(format!(
            "upstream answered {} steps, own mode {}",
            upstream_replies.len(),
            own_replies.len()
        ));
    }
    differences.extend(reply_differences(&upstream_replies, &own_replies));
    eprintln!("{} differences", differences.len());
    for difference in &differences {
        eprintln!("  {difference}");
    }
    drop(upstream);
    assert!(differences.is_empty(), "{} differences", differences.len());
}
