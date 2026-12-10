//! Codex's app-server through own mode and upstream, on the same replay
//! transcript. Both sides run a fake binary with their own scratch Codex home.
//!
//! TERN_UPSTREAM_DIR=<installed checkout> TERN_NODE=<node 26.13.1> \
//!   cargo test -p tern-server --test own_codex -- --ignored differential --nocapture

#[path = "own_codex/controls.rs"]
mod controls;
mod harness;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};
use tern_server::own;
use tern_server_provider::registry::RustAdapters;

use harness::*;

const INSTANCE: &str = "replay-codex";
const THREAD: &str = "t-codex";
const PROMPT: &str = "Replay a Codex turn.";
const ANSWER: &str = "Codex replay finished.";
const DISPATCH: &str = "orchestration.dispatchCommand";
const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");
const TABLES: &[&str] = &[
    "orchestration_v2_projection_provider_threads",
    "orchestration_v2_projection_provider_turns",
    "orchestration_v2_projection_messages",
    "orchestration_v2_projection_turn_items",
];

struct Replay {
    base: PathBuf,
    log: PathBuf,
    binary: PathBuf,
}

impl Replay {
    fn setup_with(
        scratch: &Path,
        side: &str,
        node: &Path,
        workspace: &Path,
        transcript: &str,
    ) -> Self {
        let base = scratch.join(side);
        let home = base.join("codex-home");
        let userdata = base.join("userdata");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&userdata).unwrap();
        let binary = base.join("codex");
        let log = base.join("codex-replay.jsonl");
        let fixtures = Path::new(FIXTURES);
        let args = [
            node,
            &fixtures.join("fake-codex.mjs"),
            &fixtures.join(transcript),
            workspace,
            log.as_path(),
        ]
        .map(|path| format!("'{}'", path.to_string_lossy().replace('\'', "'\\''")))
        .join(" ");
        fs::write(&binary, format!("#!/bin/sh\nexec {args} \"$@\"\n")).unwrap();
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o755)).unwrap();
        let settings = json!({
            "providerInstances": {
                INSTANCE: {
                    "displayName": "Codex (replay)",
                    "driver": "codex",
                    "config": { "binaryPath": binary, "homePath": home },
                },
            },
        });
        fs::write(userdata.join("settings.json"), settings.to_string()).unwrap();
        Self { base, log, binary }
    }

    async fn run(&self, address: &str, db: &Path, workspace: &Path) {
        let mut socket = open(address).await;
        let project = json!({
            "type": "project.create", "commandId": "s-p-main", "projectId": "p-main",
            "title": "Codex replay", "workspaceRoot": workspace,
        });
        let reply = call(&mut socket, 1, "projects.mutate", &project).await;
        assert_eq!(reply["_tag"], "Success", "{reply}");

        let mut create = replay::create_thread(THREAD, "default");
        create["modelSelection"] = json!({ "instanceId": INSTANCE, "model": "gpt-5.4" });
        let reply = call(&mut socket, 2, DISPATCH, &create).await;
        assert_eq!(reply["_tag"], "Success", "{reply}");

        let mut message = replay::message(THREAD, 0);
        message["text"] = json!(PROMPT);
        let reply = call(&mut socket, 3, DISPATCH, &message).await;
        assert_eq!(reply["_tag"], "Success", "{reply}");

        let settled = async {
            replay::settle(db, THREAD, 1).await;
            replay::effects_done(db, THREAD).await;
            self.assert_replay_complete().await;
        };
        assert!(
            tokio::time::timeout(Duration::from_secs(25), settled)
                .await
                .is_ok(),
            "Codex did not settle and finish replay ({})",
            self.base.display()
        );
    }

    async fn assert_replay_complete(&self) {
        // The fake app-server writes this marker after sending its final frame.
        loop {
            let events = match fs::read_to_string(&self.log) {
                Ok(events) => events,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
                Err(error) => panic!("read {}: {error}", self.log.display()),
            };
            assert!(!events.contains("replay-error"), "{events}");
            if events.contains("replay-complete") {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
}

/// The commands are transcript data. The fake app-server never executes them.
fn tool_transcript(scratch: &Path) -> PathBuf {
    let mut transcript: Value =
        serde_json::from_str(include_str!("fixtures/codex-turn-replay.json")).unwrap();
    let entries = transcript["entries"].as_array_mut().unwrap();
    let start = entries
        .iter_mut()
        .find(|entry| {
            entry["type"] == "expect_outbound" && entry["frame"]["method"] == "thread/start"
        })
        .unwrap();
    start["frame"]["params"]["config"] = json!({
        "shell_environment_policy.set.T3CODE_THREAD_ID": THREAD,
        "tools.update_plan.enabled": true,
        "mcp_optional_startup_grace_ms": 10_000,
    });
    let answer = entries
        .iter()
        .position(|entry| entry["frame"]["params"]["item"]["type"] == "agentMessage")
        .unwrap();
    let item = |method, item: Value| {
        json!({
            "type": "emit_inbound",
            "frame": {"method": method, "params": {
                "threadId": "codex-replay-thread", "turnId": "codex-replay-turn",
                "completedAtMs": 1782622441000u64, "item": item,
            }},
        })
    };
    let started = json!({"id": "command", "type": "commandExecution", "command": "printf result",
        "cwd": "/tmp", "commandActions": [], "status": "inProgress"});
    let mut completed = started.clone();
    completed["status"] = json!("completed");
    completed["aggregatedOutput"] = json!("result");
    completed["exitCode"] = json!(0);
    entries.splice(answer..answer, [
        item("item/started", started),
        json!({"type": "emit_inbound", "frame": {"method": "item/commandExecution/outputDelta", "params": {
            "threadId": "codex-replay-thread", "turnId": "codex-replay-turn", "itemId": "command", "delta": "result",
        }}}),
        item("item/completed", completed),
        item("item/completed", json!({"id": "file", "type": "fileChange", "status": "completed",
            "changes": [{"path": "result.txt", "kind": {"type": "add"}, "diff": "result\n"}]})),
        item("item/completed", json!({"id": "mcp", "type": "mcpToolCall", "status": "completed",
            "server": "scratch", "tool": "inspect", "arguments": {"name": "result"},
            "result": {"content": [], "structuredContent": {"found": true}}})),
        item("item/completed", json!({"id": "dynamic", "type": "dynamicToolCall", "status": "completed",
            "tool": "record", "arguments": {"value": 1}, "success": true,
            "contentItems": [{"type": "inputText", "text": "recorded"}]})),
        item("item/completed", json!({"id": "search", "type": "webSearch", "query": "scratch",
            "action": {"type": "search", "query": "scratch"}})),
    ]);
    let path = scratch.join("tool-replay.json");
    fs::write(&path, transcript.to_string()).unwrap();
    path
}

/// The current bridge orchestration opens a per-thread session. Upstream's
/// Codex driver shares one app-server per instance. Compare the projected
/// native thread, turns and items while keeping that existing difference
/// explicit. With a native Codex adapter the session IDs must also match.
fn comparable_rows(
    db: &Path,
    scratch: &Path,
    local_session: bool,
) -> std::collections::BTreeMap<String, Vec<String>> {
    let mut rows = dump(db, scratch, Some(TABLES));
    if local_session {
        let local = format!("provider-session:provider-instance:{INSTANCE}:thread:{THREAD}:<uuid>");
        let shared = format!("provider-session:provider-instance:{INSTANCE}:shared");
        let sessions = rows
            .get_mut("orchestration_v2_projection_provider_threads")
            .expect("provider threads projection");
        assert_eq!(sessions.len(), 1, "{sessions:?}");
        assert!(sessions[0].contains(&local), "{sessions:?}");
        sessions[0] = sessions[0].replace(&local, &shared);
    }
    rows
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs an installed upstream checkout and Node; see the file's comment"]
async fn differential() {
    compare(RustAdapters::default()).await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs an installed upstream checkout and Node; see the file's comment"]
async fn differential_rust() {
    compare(RustAdapters::parse("codex")).await;
}

fn capabilities(db: &Path) -> Value {
    let connection =
        rusqlite::Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap();
    let session: String = connection
        .query_row(
            "SELECT payload_json FROM orchestration_v2_projection_provider_sessions WHERE provider_instance_id = ?1",
            [INSTANCE],
            |row| row.get(0),
        )
        .unwrap();
    let session: Value = serde_json::from_str(&session).unwrap();
    let capabilities = session["capabilities"].clone();
    assert!(capabilities.is_object(), "{capabilities}");
    capabilities
}

async fn compare(adapters: RustAdapters) {
    let checkout = PathBuf::from(std::env::var_os("TERN_UPSTREAM_DIR").expect("TERN_UPSTREAM_DIR"));
    let node = PathBuf::from(std::env::var_os("TERN_NODE").expect("TERN_NODE"));
    let scratch = scratch_dir();
    let workspace = scratch.join("workspace");
    fs::create_dir(&workspace).unwrap();
    let path = format!("{}:/usr/bin:/bin", node.parent().unwrap().display());

    let transcript = tool_transcript(&scratch);
    let transcript = transcript.to_str().unwrap();
    let upstream_replay = Replay::setup_with(&scratch, "upstream", &node, &workspace, transcript);
    let upstream = start_upstream_with(
        &checkout,
        &node,
        &scratch,
        &[
            ("PATH", path.clone()),
            ("npm_config_offline", "true".to_owned()),
        ],
    );
    let upstream_db = upstream.base_dir.join("userdata/statev2.sqlite");
    let upstream_address = format!(
        "ws://127.0.0.1:{}/ws?orchestrationProtocol=2#{}",
        upstream.port, upstream.token
    );
    upstream_replay
        .run(&upstream_address, &upstream_db, &workspace)
        .await;

    let own_replay = Replay::setup_with(&scratch, "own", &node, &workspace, transcript);
    let bridge_home = scratch.join("bridge-home");
    fs::create_dir(&bridge_home).unwrap();
    let (own, own_address) = start_own_with(&own_replay.base, scratch_tools(&bridge_home)).await;
    let mut command = own::source_bridge(&node, &checkout)
        .env("HOME", &bridge_home)
        .env("PATH", path)
        .env("TMPDIR", &scratch)
        .env("npm_config_offline", "true");
    command.clear_env = true;
    let native = adapters.enabled("codex");
    own.attach_bridge_with_adapters(command, adapters);
    own_replay
        .run(&own_address, own.db.path(), &workspace)
        .await;

    assert_eq!(capabilities(&upstream_db), capabilities(own.db.path()));
    let mut upstream_rows = comparable_rows(&upstream_db, &scratch, false);
    assert!(
        upstream_rows
            .values()
            .flatten()
            .any(|row| row.contains(ANSWER)),
        "{upstream_rows:#?}"
    );
    for kind in [
        "command_execution",
        "file_change",
        "dynamic_tool",
        "web_search",
    ] {
        assert!(
            upstream_rows["orchestration_v2_projection_turn_items"]
                .iter()
                .any(|row| { row.contains(&format!(r#"\"type\":\"{kind}\""#)) }),
            "upstream did not project {kind}: {upstream_rows:#?}"
        );
    }
    if native {
        // The bridge offers a follow-up wake when an outliving command finishes.
        // The opt-in adapter projects tool items but does not offer those wakes yet.
        let rows = upstream_rows
            .get_mut("orchestration_v2_projection_turn_items")
            .unwrap();
        for raw in rows {
            let mut row: Value = serde_json::from_str(raw).unwrap();
            if row["type"] != "command_execution" {
                continue;
            }
            let payload = row["payload_json"].as_str().unwrap();
            let mut payload: Value = serde_json::from_str(payload).unwrap();
            if payload["completionWake"] == "always" {
                payload
                    .as_object_mut()
                    .unwrap()
                    .shift_remove("completionWake");
                row["payload_json"] = json!(payload.to_string());
                *raw = row.to_string();
            }
        }
    }
    let own_rows = comparable_rows(own.db.path(), &scratch, true);
    let differences = table_differences(&upstream_rows, &own_rows);
    assert!(differences.is_empty(), "{}", differences.join("\n"));
}

/// Exercise the Rust client on the same executable used in the differential,
/// before routing providers in own mode to the Rust adapter.
#[tokio::test]
#[ignore = "needs Node for the fake Codex app-server"]
async fn rust_client() {
    use tern_server_codex::methods::{
        Capabilities, ClientInfo, Initialize, ThreadStart, TurnStart, UserInput,
    };
    use tern_server_codex::turns::{Turn, TurnContext};
    use tern_server_codex::{Client, Event};

    let node = PathBuf::from(std::env::var_os("TERN_NODE").expect("TERN_NODE"));
    let scratch = scratch_dir();
    let workspace = scratch.join("workspace");
    fs::create_dir(&workspace).unwrap();
    let replay = Replay::setup_with(
        &scratch,
        "rust",
        &node,
        &workspace,
        "codex-turn-replay.json",
    );
    let mut command = tokio::process::Command::new(&replay.binary);
    command
        .arg("app-server")
        .env_clear()
        .env("HOME", &replay.base)
        .env("CODEX_HOME", replay.base.join("codex-home"));
    let (client, mut events) = Client::spawn(command).unwrap();
    let initialized = client
        .call(Initialize {
            client_info: ClientInfo {
                name: "tern".to_owned(),
                title: "tern".to_owned(),
                version: "test".to_owned(),
            },
            capabilities: Capabilities {
                experimental_api: true,
                opt_out_notification_methods: vec!["turn/diff/updated".to_owned()],
            },
        })
        .await
        .unwrap();
    assert_eq!(
        initialized.codex_home,
        replay.base.join("codex-home").to_string_lossy()
    );
    client.notify("initialized", Value::Null).await.unwrap();
    let thread = client
        .call(ThreadStart {
            cwd: workspace.to_string_lossy().into_owned(),
            model: None,
            config: None,
        })
        .await
        .unwrap()
        .thread;

    let started = client
        .call(TurnStart {
            thread_id: thread.id.clone(),
            input: vec![UserInput::Text {
                text: PROMPT.to_owned(),
            }],
            cwd: workspace.to_string_lossy().into_owned(),
            model: "gpt-5.4".to_owned(),
            approval_policy: json!({"granular": {
                "mcp_elicitations": true, "request_permissions": false,
                "rules": false, "sandbox_approval": false, "skill_approval": false,
            }}),
            sandbox_policy: json!({"type": "dangerFullAccess"}),
            approvals_reviewer: "user".to_owned(),
            summary: "auto".to_owned(),
            effort: None,
            collaboration_mode: None,
        })
        .await
        .unwrap();
    assert_eq!(started.turn.status, "inProgress");
    let mut turn = Turn::new(
        TurnContext {
            native_thread_id: thread.id,
            thread_id: THREAD.to_owned(),
            run_id: "test-run".to_owned(),
            run_attempt_id: "test-attempt".to_owned(),
            root_node_id: "test-root".to_owned(),
            provider_thread_id: "test-thread".to_owned(),
            run_ordinal: 1,
            provider_turn_ordinal: 1,
        },
        &started.turn,
    );
    let collect = async {
        let mut reports = Vec::new();
        while let Some(event @ Event::Notification { .. }) = events.recv().await {
            let completed =
                matches!(&event, Event::Notification { method, .. } if method == "turn/completed");
            reports.extend(
                turn.handle(event, jiff::Timestamp::now())
                    .into_iter()
                    .map(|event| event.encode()),
            );
            if completed {
                break;
            }
        }
        assert!(reports.iter().any(|event| {
            event["type"] == "message.updated" && event["message"]["text"] == ANSWER
        }));
        assert_eq!(reports.last().unwrap()["type"], "turn.terminal");
        replay.assert_replay_complete().await;
    };
    tokio::time::timeout(Duration::from_secs(5), collect)
        .await
        .expect("Codex did not finish the replay within 5 seconds");
}

#[tokio::test]
#[ignore = "needs Node for the fake Codex app-server"]
async fn rust_sessions() {
    use CloseCase::*;

    let node = PathBuf::from(std::env::var_os("TERN_NODE").expect("TERN_NODE"));
    let scratch = scratch_dir();
    for (name, case) in [
        ("normal-close", Normal),
        ("cancelled-close", Cancelled),
        ("rejected-close", Rejected),
        ("late-rejection", LateRejection),
        ("late-not-loaded", LateNotLoaded),
    ] {
        exercise_session(&scratch.join(name), &node, case).await;
    }
}

#[derive(Clone, Copy)]
enum CloseCase {
    Normal,
    Cancelled,
    Rejected,
    LateRejection,
    LateNotLoaded,
}

async fn exercise_session(scratch: &Path, node: &Path, case: CloseCase) {
    use tern_server_codex::methods::{Capabilities, ClientInfo, Initialize};
    use tern_server_codex::{Error, Event, Session};

    let workspace = scratch.join("workspace");
    fs::create_dir_all(&workspace).unwrap();
    let hold_reply = !matches!(case, CloseCase::Normal);
    let has_close_notification = matches!(case, CloseCase::Normal | CloseCase::Cancelled);
    let transcript = if hold_reply {
        let mut replay: Value =
            serde_json::from_str(include_str!("fixtures/codex-session-replay.json")).unwrap();
        let entries = replay["entries"].as_array_mut().unwrap();
        let before_reply = entries
            .iter()
            .position(|entry| entry["label"] == "unsubscribe response")
            .unwrap();
        let id = entries[before_reply]["frame"]["id"].clone();
        match case {
            CloseCase::Rejected | CloseCase::LateRejection => {
                entries[before_reply]["frame"] = json!({
                    "id": id, "error": {"code": -32602, "message": "Test unsubscribe rejected"},
                });
            }
            CloseCase::LateNotLoaded => {
                entries[before_reply]["frame"] = json!({
                    "id": id, "result": {"status": "notLoaded"},
                });
            }
            CloseCase::Normal | CloseCase::Cancelled => {}
        }
        if !has_close_notification {
            entries.retain(|entry| entry["label"] != "thread/closed");
        }
        entries.splice(before_reply..before_reply, [
            json!({"type": "emit_inbound", "frame": {"method": "test/unsubscribeReceived"}}),
            json!({"type": "expect_outbound", "label": "release the native close", "frame": {"method": "test/releaseClose"}}),
        ]);
        let path = scratch.join("cancelled-close.json");
        fs::write(&path, replay.to_string()).unwrap();
        path
    } else {
        PathBuf::from("codex-session-replay.json")
    };
    let replay = Replay::setup_with(
        scratch,
        "session",
        node,
        &workspace,
        transcript.to_str().unwrap(),
    );
    let mut command = tokio::process::Command::new(&replay.binary);
    command
        .arg("app-server")
        .env_clear()
        .env("HOME", &replay.base)
        .env("CODEX_HOME", replay.base.join("codex-home"));
    let (session, _, mut events) = Session::open(
        command,
        Initialize {
            client_info: ClientInfo {
                name: "tern".to_owned(),
                title: "tern".to_owned(),
                version: "test".to_owned(),
            },
            capabilities: Capabilities {
                experimental_api: true,
                opt_out_notification_methods: vec![],
            },
        },
    )
    .await
    .unwrap();
    let cwd = workspace.to_string_lossy().into_owned();
    let thread = session.start_thread(cwd.clone()).await.unwrap();
    if hold_reply {
        let mut close = Box::pin(session.close_thread(&thread.id));
        let notification = tokio::select! {
            result = &mut close => panic!("close finished before the fake replied: {result:?}"),
            event = tokio::time::timeout(Duration::from_secs(5), events.recv()) => event.unwrap().unwrap(),
        };
        assert!(
            matches!(notification, Event::Notification { method, .. } if method == "test/unsubscribeReceived")
        );
        if matches!(case, CloseCase::LateRejection | CloseCase::LateNotLoaded) {
            tokio::time::pause();
            let error = close.await.unwrap_err();
            tokio::time::resume();
            assert!(matches!(error, Error::Timeout(method) if method == "thread/unsubscribe"));
        } else {
            drop(close);
        }
    } else {
        session.close_thread(&thread.id).await.unwrap();
    }
    let mut resume = Box::pin(session.resume_thread(&thread.id, cwd));
    if hold_reply {
        // The fake expects the release before it will accept thread/resume.
        tokio::select! {
            biased;
            result = resume.as_mut() => panic!("resume finished before the native close: {result:?}"),
            () = std::future::ready(()) => {}
        }
        session
            .client()
            .notify("test/releaseClose", Value::Null)
            .await
            .unwrap();
    }
    let resumed = tokio::time::timeout(Duration::from_secs(5), resume)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(resumed.id, thread.id);
    if has_close_notification {
        let closed = tokio::time::timeout(Duration::from_secs(5), events.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(closed, Event::Notification { method, params }
            if method == "thread/closed" && params["threadId"] == thread.id));
    }
    // The fake records replay completion after writing the resume reply. A
    // subsequent housekeeping reply confirms that it has written the log.
    session
        .client()
        .request("config/read", Value::Null)
        .await
        .unwrap();
    let events = fs::read_to_string(&replay.log).unwrap();
    assert!(events.contains("replay-complete"), "{events}");
    assert!(!events.contains("replay-error"), "{events}");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Node and an installed upstream checkout to attach the bridge services"]
async fn rust_controls() {
    controls::run().await;
}
