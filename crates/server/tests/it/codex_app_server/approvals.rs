//! What Codex asks during a turn, through own mode: which requests tern accepts itself under full
//! access, and which wait for a person in each runtime mode.

use super::*;

const COMMAND: &str = "item/commandExecution/requestApproval";
const ELICITATION: &str = "mcpServer/elicitation/request";

/// One request of Codex's, and the answer it gets in full access and in the other modes.
struct Ask {
    id: &'static str,
    method: &'static str,
    params: Value,
    full_access: Outcome,
    others: Outcome,
}

#[derive(Clone)]
enum Outcome {
    /// tern answers with this and shows nothing.
    Unasked(Value),
    /// A person is asked, and declines.
    Declined,
}

impl Ask {
    fn outcome(&self, mode: &str) -> &Outcome {
        if mode == "full-access" {
            &self.full_access
        } else {
            &self.others
        }
    }

    fn answer(&self, mode: &str) -> Value {
        match self.outcome(mode) {
            Outcome::Unasked(answer) => answer.clone(),
            Outcome::Declined if self.method == COMMAND => json!({ "decision": "decline" }),
            Outcome::Declined => json!({ "action": "decline" }),
        }
    }
}

fn asks() -> Vec<Ask> {
    let form = json!({ "type": "object", "properties": {} });
    let tool_call = json!({ "codex_approval_kind": "mcp_tool_call" });
    vec![
        Ask {
            id: "dangerous-command",
            method: COMMAND,
            params: json!({ "itemId": "dangerous", "command": "rm -rf build" }),
            full_access: Outcome::Unasked(json!({ "decision": "accept" })),
            others: Outcome::Declined,
        },
        Ask {
            id: "network-command",
            method: COMMAND,
            params: json!({
                "itemId": "network", "command": "curl https://example.test",
                "networkApprovalContext": { "host": "example.test", "protocol": "https" },
            }),
            full_access: Outcome::Declined,
            others: Outcome::Declined,
        },
        Ask {
            id: "mcp-tool",
            method: ELICITATION,
            params: json!({
                "serverName": "tern", "mode": "form", "_meta": tool_call,
                "message": "Allow the tern MCP server to run tool \"tern_thread_send\"?",
                "requestedSchema": form,
            }),
            full_access: Outcome::Unasked(json!({ "action": "accept", "content": {} })),
            others: Outcome::Declined,
        },
        Ask {
            id: "own-question",
            method: ELICITATION,
            params: json!({
                "serverName": "tern-direct", "mode": "form", "_meta": null,
                "message": "Run this repository's push hooks?", "requestedSchema": form,
            }),
            full_access: Outcome::Declined,
            others: Outcome::Declined,
        },
        Ask {
            id: "unsupported",
            method: ELICITATION,
            params: json!({
                "serverName": "other", "mode": "url", "elicitationId": "page",
                "message": "Open this page.", "url": "https://example.test",
            }),
            full_access: Outcome::Unasked(json!({ "action": "cancel" })),
            others: Outcome::Unasked(json!({ "action": "cancel" })),
        },
    ]
}

pub(super) async fn run() -> TestResult {
    let node = node()?;
    let (_scratch, scratch) = scratch()?;
    let bridge_home = scratch.join("bridge-home");
    fs::create_dir(&bridge_home)?;
    for mode in [
        "full-access",
        "approval-required",
        "auto-accept-edits",
        "auto",
    ] {
        let scratch = scratch.join(mode);
        let workspace = scratch.join("workspace");
        fs::create_dir_all(&workspace)?;
        let file = scratch.join("approvals-replay.json");
        fs::write(&file, transcript(mode)?.to_string())?;
        let replay = Replay::setup_with(
            &scratch,
            "own",
            &node,
            &workspace,
            file.to_str().ok_or("invalid replay path")?,
        )?;
        let (own, address) = start_own_with(&replay.base, scratch_tools(&bridge_home)).await;
        let mut command = source_bridge(&node)?
            .env("HOME", &bridge_home)
            .env(
                "PATH",
                format!(
                    "{}:/usr/bin:/bin",
                    node.parent().ok_or("missing Node directory")?.display()
                ),
            )
            .env("TMPDIR", &scratch)
            .env("npm_config_offline", "true");
        command.clear_env = true;
        own.attach_bridge(command);
        let shown = asks()
            .iter()
            .filter(|ask| matches!(ask.outcome(mode), Outcome::Declined))
            .count();
        // Own mode's start takes over 10 seconds while macOS is slow to stop its file watches.
        tokio::time::timeout(Duration::from_secs(60), async {
            decline_each(&address, own.db.path(), &workspace, mode, shown).await?;
            replay::settle(own.db.path(), THREAD, 1).await;
            replay.assert_replay_complete().await
        })
        .await
        .map_err(|_| format!("the {mode} turn did not finish its replay"))??;
        // Nothing more was shown than what a person declined.
        assert_eq!(requests(own.db.path())?.len(), shown, "{mode}");
    }
    Ok(())
}

/// The replay of a turn that answers, with the requests before its answer. The fake app-server
/// sends each once the one before it has the answer the mode gives.
fn transcript(mode: &str) -> TestResult<Value> {
    let mut transcript: Value =
        serde_json::from_str(include_str!("../../fixtures/codex-turn-replay.json"))?;
    let entries = transcript["entries"]
        .as_array_mut()
        .ok_or("missing replay entries")?;
    let start = entries
        .iter_mut()
        .find(|entry| entry["frame"]["method"] == "turn/start")
        .ok_or("missing turn/start")?;
    if mode != "full-access" {
        let params = start["frame"]["params"]
            .as_object_mut()
            .ok_or("missing turn/start params")?;
        params.remove("approvalPolicy");
        params.remove("sandboxPolicy");
    }
    let answer = entries
        .iter()
        .position(|entry| entry["frame"]["params"]["item"]["type"] == "agentMessage")
        .ok_or("missing agent message")?;
    let exchange = asks().into_iter().flat_map(|ask| {
        let result = ask.answer(mode);
        let mut params = ask.params;
        params["threadId"] = json!("codex-replay-thread");
        params["turnId"] = json!("codex-replay-turn");
        [
            json!({ "type": "emit_inbound",
                "frame": { "id": ask.id, "method": ask.method, "params": params } }),
            json!({ "type": "expect_outbound", "label": format!("answer {}", ask.id),
                "frame": { "id": ask.id, "result": result } }),
        ]
    });
    entries.splice(answer..answer, exchange);
    Ok(transcript)
}

/// Starts the turn in `mode` and declines each request as it is shown.
async fn decline_each(
    address: &str,
    db: &Path,
    workspace: &Path,
    mode: &str,
    shown: usize,
) -> rusqlite::Result<()> {
    let mut socket = open(address).await;
    let project = json!({
        "type": "project.create", "commandId": "s-p-main", "projectId": "p-main",
        "title": "Codex approvals", "workspaceRoot": workspace,
    });
    let reply = call(&mut socket, 1, "projects.mutate", &project).await;
    assert_eq!(reply["_tag"], "Success", "{reply}");
    let mut create = replay::create_thread(THREAD, "default");
    create["modelSelection"] = json!({ "instanceId": INSTANCE, "model": "gpt-5.4" });
    create["runtimeMode"] = json!(mode);
    let reply = call(&mut socket, 2, DISPATCH, &create).await;
    assert_eq!(reply["_tag"], "Success", "{reply}");
    let mut message = replay::message(THREAD, 0);
    message["text"] = json!(PROMPT);
    let reply = call(&mut socket, 3, DISPATCH, &message).await;
    assert_eq!(reply["_tag"], "Success", "{reply}");

    let mut declined = Vec::new();
    for index in 0..shown {
        let request = loop {
            let pending = requests(db)?
                .into_iter()
                .find(|(id, status)| status == "pending" && !declined.contains(id));
            if let Some((id, _)) = pending {
                break id;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        };
        let respond = json!({
            "type": "runtime-request.respond", "commandId": format!("answer-{index}"),
            "threadId": THREAD, "requestId": request, "decision": "decline",
        });
        let reply = call(&mut socket, 4 + index as u64, DISPATCH, &respond).await;
        assert_eq!(reply["_tag"], "Success", "{reply}");
        declined.push(request);
    }
    Ok(())
}

/// The requests shown for the thread, with their status.
fn requests(db: &Path) -> rusqlite::Result<Vec<(String, String)>> {
    let connection =
        rusqlite::Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let mut statement = connection.prepare(
        "SELECT runtime_request_id, status FROM orchestration_v2_projection_runtime_requests
             WHERE thread_id = ?1",
    )?;
    statement
        .query_map([THREAD], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect()
}
