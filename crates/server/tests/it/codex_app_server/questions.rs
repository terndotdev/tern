//! Replay the public Codex async question wire shape through own-mode orchestration.

use rusqlite::OptionalExtension;

use super::*;

const NATIVE_THREAD: &str = "codex-replay-thread";
const NATIVE_TURN: &str = "codex-replay-turn";
const ANSWER_TEXT: &str =
    "Answers to your questions:\n\nPick a color\nGreen\n\nWhy?\nIt is easy to read.";

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Node for the fake Codex app-server"]
async fn answer_while_the_codex_turn_is_running() {
    run(false).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Node for the fake Codex app-server"]
async fn answer_after_the_codex_turn_completes() {
    run(true).await.unwrap();
}

fn transcript(after_completion: bool) -> TestResult<Value> {
    let mut transcript: Value =
        serde_json::from_str(include_str!("../../fixtures/codex-turn-replay.json"))?;
    let entries = transcript["entries"]
        .as_array_mut()
        .ok_or("missing replay entries")?;
    let completion = entries.pop().ok_or("missing turn completion")?;
    entries.pop().ok_or("missing ordinary message")?;
    let question = json!({
        "threadId": NATIVE_THREAD, "turnId": NATIVE_TURN, "item": {
            "type": "agentMessage", "id": "async-question", "delivery": "async",
            "phase": "final_answer", "text": "Pick a color\n- Blue\n- Green\n\nWhy?",
            "questions": [
                {"title": "Pick a color", "options": ["Blue", "Green"]},
                {"title": "Why?", "options": null}
            ]
        }
    });
    entries.extend(["item/started", "item/completed"].map(|method| {
        json!({
            "type": "emit_inbound", "frame": {"method": method, "params": question}
        })
    }));
    let input = json!([{"type": "text", "text": ANSWER_TEXT}]);
    if after_completion {
        entries.push(completion);
        entries.extend([
            json!({"type": "expect_outbound", "frame": {
                "id": 4, "method": "turn/start", "params": {"threadId": NATIVE_THREAD, "input": input}
            }}),
            json!({"type": "emit_inbound", "frame": {
                "id": 4, "result": {"turn": {"id": "answer-turn", "status": "inProgress"}}
            }}),
            json!({"type": "emit_inbound", "frame": {
                "method": "turn/started", "params": {
                    "threadId": NATIVE_THREAD, "turn": {"id": "answer-turn", "status": "inProgress"}
                }
            }}),
            json!({"type": "emit_inbound", "frame": {
                "method": "turn/completed", "params": {
                    "threadId": NATIVE_THREAD, "turn": {"id": "answer-turn", "status": "completed"}
                }
            }}),
        ]);
    } else {
        entries.extend([
            json!({"type": "expect_outbound", "frame": {
                "id": 4, "method": "turn/steer", "params": {
                    "threadId": NATIVE_THREAD, "expectedTurnId": NATIVE_TURN, "input": input
                }
            }}),
            json!({"type": "emit_inbound", "frame": {"id": 4, "result": {"turnId": NATIVE_TURN}}}),
            completion,
        ]);
    }
    Ok(transcript)
}

async fn run(after_completion: bool) -> TestResult {
    let (_scratch, scratch) = scratch()?;
    let workspace = scratch.join("workspace");
    fs::create_dir(&workspace)?;
    let node = node()?;
    let file = scratch.join("questions.json");
    fs::write(&file, transcript(after_completion)?.to_string())?;
    let replay = Replay::setup_with(
        &scratch,
        "own",
        &node,
        &workspace,
        file.to_str().ok_or("invalid replay path")?,
    )?;
    let home = scratch.join("home");
    fs::create_dir(&home)?;
    let (own, address) = start_own_with(&replay.base, scratch_tools(&home)).await?;
    let mut bridge = tern_server::bridge::Command::new(&node)
        .arg("-e")
        .arg("process.exit(1)")
        .env("HOME", &home)
        .env("PATH", &home)
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("XDG_DATA_HOME", home.join("data"))
        .env("XDG_CACHE_HOME", home.join("cache"))
        .env("XDG_STATE_HOME", home.join("state"))
        .env("T3CODE_HOME", home.join("t3"))
        .env("TERN_KEYCHAIN", "off");
    bridge.clear_env = true;
    own.attach_bridge(bridge);
    let mut socket = open(&address).await?;
    let project = json!({
        "type": "project.create", "commandId": "s-p-main", "projectId": "p-main",
        "title": "Codex questions", "workspaceRoot": workspace
    });
    let reply = call(&mut socket, 1, "projects.mutate", &project).await?;
    assert_eq!(reply["_tag"], "Success", "{reply}");
    let mut create = replay::create_thread(THREAD, "default");
    create["modelSelection"] = json!({"instanceId": INSTANCE, "model": "gpt-5.4"});
    let reply = call(&mut socket, 2, DISPATCH, &create).await?;
    assert_eq!(reply["_tag"], "Success", "{reply}");
    let mut prompt = replay::message(THREAD, 0);
    prompt["text"] = json!(PROMPT);
    let reply = call(&mut socket, 3, DISPATCH, &prompt).await?;
    assert_eq!(reply["_tag"], "Success", "{reply}");

    let request_id = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let request = own.db.read(|tx| tx.query_row(
                "SELECT request.runtime_request_id, item.payload_json
                 FROM orchestration_v2_projection_runtime_requests AS request
                 JOIN orchestration_v2_projection_turn_items AS item ON item.node_id = request.node_id
                 JOIN orchestration_v2_projection_runs AS run ON run.run_id = item.run_id
                 WHERE request.thread_id = ?1 AND request.status = 'pending' AND request.kind = 'user_input'
                   AND json_extract(request.payload_json, '$.responseCapability.type') = 'message'
                   AND run.status = ?2",
                [THREAD, if after_completion { "completed" } else { "running" }],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
            ).optional())?;
            if let Some((id, item)) = request {
                let item: Value = serde_json::from_str(&item)?;
                assert_eq!(item["questions"][0]["options"][1]["label"], "Green");
                assert_eq!(item["questions"][1]["options"], json!([]));
                return Ok::<_, Box<dyn std::error::Error>>(id);
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }).await??;

    let mut answer = json!({
        "type": "runtime-request.respond", "commandId": "incomplete-answer", "threadId": THREAD,
        "requestId": request_id, "answers": {"question-1": "Green"},
    });
    let refused = call(&mut socket, 4, DISPATCH, &answer).await?;
    assert_eq!(refused["_tag"], "Failure", "{refused}");
    answer["commandId"] = json!("answer");
    answer["answers"]["question-2"] = json!("It is easy to read.");
    let reply = call(&mut socket, 5, DISPATCH, &answer).await?;
    assert_eq!(reply["_tag"], "Success", "{reply}");
    let duplicate = call(&mut socket, 6, DISPATCH, &answer).await?;
    assert_eq!(duplicate, reply);
    answer["commandId"] = json!("already-answered");
    let refused = call(&mut socket, 7, DISPATCH, &answer).await?;
    assert_eq!(refused["_tag"], "Failure", "{refused}");

    tokio::time::timeout(Duration::from_secs(30), async {
        replay.assert_replay_complete().await?;
        replay::settle(own.db.path(), THREAD, if after_completion { 2 } else { 1 }).await;
        replay::effects_done(own.db.path(), THREAD).await;
        let status = own.db.read::<_, rusqlite::Error>(|tx| tx.query_row(
            "SELECT status FROM orchestration_v2_projection_runtime_requests WHERE runtime_request_id = ?1",
            [&request_id],
            |row| row.get::<_, String>(0),
        ))?;
        assert_eq!(status, "resolved");
        Ok::<_, Box<dyn std::error::Error>>(())
    }).await??;
    Ok(())
}
