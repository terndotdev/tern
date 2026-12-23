//! Codex's app-server through tern's Rust client, its sessions and own mode, on a fake
//! app-server (`fixtures/fake-codex.mjs`) that plays a transcript and checks each frame tern
//! sends against it. No Codex or model runs.
//!
//! The tests need Node (`TERN_NODE`, or `node` on `PATH`), and `approvals`, `controls`,
//! `limited_turns` and `tool_turn` the Claude adapter's packages (`npm ci --omit=optional` in
//! `bridge/`), since own mode attaches the adapter from source:
//!
//! ```sh
//! cargo test -p tern-server --test it -- --ignored codex_app_server::
//! ```

mod approvals;
mod controls;
mod limits;
mod questions;

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};

use crate::common::*;

const INSTANCE: &str = "replay-codex";
const THREAD: &str = "t-codex";
const PROMPT: &str = "Replay a Codex turn.";
const ANSWER: &str = "Codex replay finished.";
const DISPATCH: &str = "orchestration.dispatchCommand";
const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");
/// The tables `controls` looks through for what the turns projected.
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

/// A `codex` in `folder` that runs `program` with the arguments it is given after the program's
/// own, as npm installs one: a shell script, or `codex.cmd` on Windows.
#[cfg(unix)]
fn launcher(folder: &Path, program: &[&Path]) -> std::io::Result<PathBuf> {
    use std::os::unix::fs::PermissionsExt;

    let path = folder.join("codex");
    let program: Vec<_> = program
        .iter()
        .map(|part| format!("'{}'", part.to_string_lossy().replace('\'', "'\\''")))
        .collect();
    fs::write(
        &path,
        format!("#!/bin/sh\nexec {} \"$@\"\n", program.join(" ")),
    )?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755))?;
    Ok(path)
}

#[cfg(windows)]
fn launcher(folder: &Path, program: &[&Path]) -> std::io::Result<PathBuf> {
    let path = folder.join("codex.cmd");
    let program: Vec<_> = program
        .iter()
        .map(|part| format!("\"{}\"", part.display()))
        .collect();
    fs::write(&path, format!("@{} %*\r\n", program.join(" ")))?;
    Ok(path)
}

impl Replay {
    fn setup_with(
        scratch: &Path,
        side: &str,
        node: &Path,
        workspace: &Path,
        transcript: &str,
    ) -> std::io::Result<Self> {
        let base = scratch.join(side);
        let home = base.join("codex-home");
        let userdata = base.join("userdata");
        fs::create_dir_all(&home)?;
        fs::create_dir_all(&userdata)?;
        let log = base.join("codex-replay.jsonl");
        let fixtures = Path::new(FIXTURES);
        let (fake, transcript) = (fixtures.join("fake-codex.mjs"), fixtures.join(transcript));
        let binary = launcher(&base, &[node, &fake, &transcript, workspace, &log])?;
        let settings = json!({
            "providerInstances": {
                INSTANCE: {
                    "displayName": "Codex (replay)",
                    "driver": "codex",
                    "config": {
                        "binaryPath": binary,
                        "homePath": home,
                        "launchArgs": "-c 'fixture.label=two words'",
                    },
                    "environment": [{ "name": "CODEX_REPLAY_FIXTURE", "value": "instance-env" }],
                },
            },
        });
        fs::write(userdata.join("settings.json"), settings.to_string())?;
        Ok(Self { base, log, binary })
    }

    async fn run(&self, address: &str, db: &Path, workspace: &Path) -> TestResult {
        let mut socket = open(address).await?;
        let project = json!({
            "type": "project.create", "commandId": "s-p-main", "projectId": "p-main",
            "title": "Codex replay", "workspaceRoot": workspace,
        });
        let reply = call(&mut socket, 1, "projects.mutate", &project).await?;
        assert_eq!(reply["_tag"], "Success", "{reply}");

        let mut create = replay::create_thread(THREAD, "default");
        create["modelSelection"] = json!({ "instanceId": INSTANCE, "model": "gpt-5.4" });
        let reply = call(&mut socket, 2, DISPATCH, &create).await?;
        assert_eq!(reply["_tag"], "Success", "{reply}");

        let mut message = replay::message(THREAD, 0);
        message["text"] = json!(PROMPT);
        let reply = call(&mut socket, 3, DISPATCH, &message).await?;
        assert_eq!(reply["_tag"], "Success", "{reply}");

        let settled = async {
            replay::settle(db, THREAD, 1).await;
            replay::effects_done(db, THREAD).await;
            self.assert_replay_complete().await
        };
        // Own mode's start takes over 10 seconds while macOS is slow to stop its file watches.
        tokio::time::timeout(Duration::from_secs(60), settled)
            .await
            .map_err(|_| {
                format!(
                    "Codex did not settle and finish replay ({})",
                    self.base.display()
                )
            })?
    }

    async fn assert_replay_complete(&self) -> TestResult {
        // The fake app-server writes this marker after sending its final frame.
        loop {
            let events = match fs::read_to_string(&self.log) {
                Ok(events) => events,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
                Err(error) => return Err(format!("read {}: {error}", self.log.display()).into()),
            };
            assert!(!events.contains("replay-error"), "{events}");
            if events.contains("replay-complete") {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
}

/// The commands are transcript data. The fake app-server never executes them.
fn tool_transcript(scratch: &Path) -> TestResult<PathBuf> {
    let mut transcript: Value =
        serde_json::from_str(include_str!("../fixtures/codex-turn-replay.json"))?;
    transcript["metadata"]["verifyInstanceLaunch"] = json!(true);
    let entries = transcript["entries"]
        .as_array_mut()
        .ok_or("missing replay entries")?;
    let start = entries
        .iter_mut()
        .find(|entry| {
            entry["type"] == "expect_outbound" && entry["frame"]["method"] == "thread/start"
        })
        .ok_or("missing thread/start")?;
    start["frame"]["params"]["config"] = json!({
        "shell_environment_policy.set.TERN_THREAD_ID": THREAD,
        "tools.update_plan.enabled": true,
        "mcp_optional_startup_grace_ms": 10_000,
    });
    let answer = entries
        .iter()
        .position(|entry| entry["frame"]["params"]["item"]["type"] == "agentMessage")
        .ok_or("missing agent message")?;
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
    fs::write(&path, transcript.to_string())?;
    Ok(path)
}

/// Own mode runs a turn on the Codex instance, launched with its arguments and environment
/// (`verifyInstanceLaunch`), and projects the answer and each kind of tool item the turn had.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Node and the Claude adapter's packages; see the file's comment"]
async fn tool_turn() -> TestResult {
    let node = node().unwrap();
    let (_scratch, scratch) = scratch().unwrap();
    let workspace = scratch.join("workspace");
    fs::create_dir(&workspace).unwrap();
    let transcript = tool_transcript(&scratch).unwrap();
    let replay = Replay::setup_with(
        &scratch,
        "own",
        &node,
        &workspace,
        transcript.to_str().unwrap(),
    )
    .unwrap();
    let bridge_home = scratch.join("bridge-home");
    fs::create_dir(&bridge_home).unwrap();
    let (own, address) = start_own_with(&replay.base, scratch_tools(&bridge_home)).await?;
    own.attach_bridge(clean_bridge(&node, &bridge_home, &scratch).unwrap());
    replay
        .run(&address, own.db.path(), &workspace)
        .await
        .unwrap();

    let connection = rusqlite::Connection::open_with_flags(
        own.db.path(),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let answered: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM orchestration_v2_projection_messages \
             WHERE thread_id = ?1 AND role = 'assistant' AND instr(payload_json, ?2) > 0",
            [THREAD, ANSWER],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(answered, 1, "the answer was projected");
    let mut statement = connection
        .prepare("SELECT type FROM orchestration_v2_projection_turn_items WHERE thread_id = ?1")
        .unwrap();
    let kinds: Vec<String> = statement
        .query_map([THREAD], |row| row.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    for kind in [
        "command_execution",
        "file_change",
        "dynamic_tool",
        "web_search",
    ] {
        assert!(
            kinds.iter().any(|projected| projected == kind),
            "own mode did not project {kind}: {kinds:?}"
        );
    }
    Ok(())
}

/// The Rust client runs a turn on the fake app-server, and the turn's reports end it.
#[tokio::test]
#[ignore = "needs Node; see the file's comment"]
async fn client() {
    use tern_server_codex::methods::{
        Capabilities, ClientInfo, Initialize, ThreadStart, TurnStart, UserInput,
    };
    use tern_server_codex::turns::{Access, Turn, TurnContext};
    use tern_server_codex::{Client, Event};

    let node = node().unwrap();
    let (_scratch, scratch) = scratch().unwrap();
    let workspace = scratch.join("workspace");
    fs::create_dir(&workspace).unwrap();
    let replay = Replay::setup_with(
        &scratch,
        "rust",
        &node,
        &workspace,
        "codex-turn-replay.json",
    )
    .unwrap();
    let mut command = tokio::process::Command::new(&replay.binary);
    command
        .arg("app-server")
        .env_clear()
        .envs(system_root())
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
            access: Access::Full,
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
        replay.assert_replay_complete().await.unwrap();
    };
    tokio::time::timeout(Duration::from_secs(5), collect)
        .await
        .expect("Codex did not finish the replay within 5 seconds");
}

/// A session closes a thread and resumes it, whether the app-server confirms the close, cancels
/// it, rejects it or answers too late.
#[tokio::test]
#[ignore = "needs Node; see the file's comment"]
async fn sessions() {
    use CloseCase::*;

    let node = node().unwrap();
    let (_scratch, scratch) = scratch().unwrap();
    for (name, case) in [
        ("normal-close", Normal),
        ("cancelled-close", Cancelled),
        ("rejected-close", Rejected),
        ("late-rejection", LateRejection),
        ("late-not-loaded", LateNotLoaded),
    ] {
        exercise_session(&scratch.join(name), &node, case)
            .await
            .unwrap();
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

async fn exercise_session(scratch: &Path, node: &Path, case: CloseCase) -> TestResult {
    use tern_server_codex::methods::{Capabilities, ClientInfo, Initialize};
    use tern_server_codex::{Error, Event, Session};

    let workspace = scratch.join("workspace");
    fs::create_dir_all(&workspace)?;
    let hold_reply = !matches!(case, CloseCase::Normal);
    let has_close_notification = matches!(case, CloseCase::Normal | CloseCase::Cancelled);
    let transcript = if hold_reply {
        let mut replay: Value =
            serde_json::from_str(include_str!("../fixtures/codex-session-replay.json"))?;
        let entries = replay["entries"]
            .as_array_mut()
            .ok_or("missing session entries")?;
        let before_reply = entries
            .iter()
            .position(|entry| entry["label"] == "unsubscribe response")
            .ok_or("missing unsubscribe response")?;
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
        fs::write(&path, replay.to_string())?;
        path
    } else {
        PathBuf::from("codex-session-replay.json")
    };
    let replay = Replay::setup_with(
        scratch,
        "session",
        node,
        &workspace,
        transcript.to_str().ok_or("invalid transcript path")?,
    )?;
    let mut command = tokio::process::Command::new(&replay.binary);
    command
        .arg("app-server")
        .env_clear()
        .envs(system_root())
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
    .await?;
    let cwd = workspace.to_string_lossy().into_owned();
    let thread = session.start_thread(cwd.clone()).await?;
    if hold_reply {
        let mut close = Box::pin(session.close_thread(&thread.id));
        let notification = tokio::select! {
            result = &mut close => return Err(format!("close finished before the fake replied: {result:?}").into()),
            event = tokio::time::timeout(Duration::from_secs(5), events.recv()) => event?.ok_or("session ended before unsubscribe notification")?,
        };
        assert!(
            matches!(notification, Event::Notification { method, .. } if method == "test/unsubscribeReceived")
        );
        if matches!(case, CloseCase::LateRejection | CloseCase::LateNotLoaded) {
            // Past the 30 seconds a request waits. The paused clock moves by itself only while
            // nothing reads in a blocking task, as Windows reads a program's pipes.
            tokio::time::pause();
            tokio::time::advance(Duration::from_secs(31)).await;
            let result = close.await;
            tokio::time::resume();
            assert!(
                matches!(result, Err(Error::Timeout(method)) if method == "thread/unsubscribe")
            );
        } else {
            drop(close);
        }
    } else {
        session.close_thread(&thread.id).await?;
    }
    let mut resume = Box::pin(session.resume_thread(&thread.id, cwd));
    if hold_reply {
        // The fake expects the release before it will accept thread/resume.
        tokio::select! {
            biased;
            result = resume.as_mut() => return Err(format!("resume finished before the native close: {result:?}").into()),
            () = std::future::ready(()) => {}
        }
        session
            .client()
            .notify("test/releaseClose", Value::Null)
            .await?;
    }
    let resumed = tokio::time::timeout(Duration::from_secs(5), resume).await??;
    assert_eq!(resumed.id, thread.id);
    if has_close_notification {
        let closed = tokio::time::timeout(Duration::from_secs(5), events.recv())
            .await?
            .ok_or("session ended before thread/closed")?;
        assert!(matches!(closed, Event::Notification { method, params }
            if method == "thread/closed" && params["threadId"] == thread.id));
    }
    // The fake records replay completion after writing the resume reply. A
    // subsequent housekeeping reply confirms that it has written the log.
    session.client().request("config/read", Value::Null).await?;
    let events = fs::read_to_string(&replay.log)?;
    assert!(events.contains("replay-complete"), "{events}");
    assert!(!events.contains("replay-error"), "{events}");
    Ok(())
}

/// Codex's native controls through own mode: compaction, a fork, steering and stopping it,
/// rollback, an approval and rate limits.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Node and the Claude adapter's packages; see the file's comment"]
async fn controls() {
    controls::run().await.unwrap();
}

/// Full access answers Codex's commands and MCP tool calls itself and shows a person the rest; the
/// other modes show them all.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Node and the Claude adapter's packages; see the file's comment"]
async fn approvals() {
    approvals::run().await.unwrap();
}

/// A turn stopped by the usage limit leaves its thread limited, with the reset however Codex
/// tells it.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Node and the Claude adapter's packages; see the file's comment"]
async fn limited_turns() {
    limits::run().await.unwrap();
}
