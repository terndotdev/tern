//! Exercise native Codex controls through orchestration and the fake app-server.

use super::*;

pub(super) async fn run() -> TestResult {
    let node = node()?;
    let (_scratch, scratch) = scratch()?;
    let workspace = scratch.join("workspace");
    let home = scratch.join("bridge-home");
    repository(&workspace)?;
    git(
        &workspace,
        &[
            "-c",
            "user.name=Replay",
            "-c",
            "user.email=replay@example.test",
            "commit",
            "--allow-empty",
            "-qm",
            "Replay baseline",
        ],
    )?;
    fs::create_dir(&home)?;

    let mut transcript: Value =
        serde_json::from_str(include_str!("../../fixtures/codex-turn-replay.json"))?;
    let entries = transcript["entries"]
        .as_array_mut()
        .ok_or("missing replay entries")?;
    let answer = entries
        .iter()
        .position(|entry| entry["frame"]["params"]["item"]["type"] == "agentMessage")
        .ok_or("missing agent message")?;
    entries.splice(answer..answer, [
        json!({"type": "emit_inbound", "frame": {"id": "approval-rpc", "method": "item/commandExecution/requestApproval",
            "params": {"threadId": "codex-replay-thread", "turnId": "codex-replay-turn", "itemId": "approval-item",
                "approvalId": "approval-native", "command": "curl https://example.test",
                // Full access asks a person about the network only.
                "networkApprovalContext": {"host": "example.test", "protocol": "https"}}}}),
        json!({"type": "expect_outbound", "label": "refresh usage from the active process", "frame": {
            "id": 12, "method": "account/rateLimits/read",
        }}),
        json!({"type": "emit_inbound", "frame": {"id": 12, "result": {"rateLimits": {
            "limitId": "codex", "primary": {"usedPercent": 37, "windowDurationMins": 300},
            "secondary": {"usedPercent": 51, "windowDurationMins": 10080},
        }}}}),
        json!({"type": "expect_outbound", "label": "answer the Codex approval", "frame": {"id": "approval-rpc",
            "result": {"decision": "decline"}}}),
        json!({"type": "emit_inbound", "frame": {"method": "account/rateLimits/updated", "params": {
            "rateLimits": {"limitId": "codex", "primary": {"usedPercent": 38}},
        }}}),
    ]);
    let thread = "codex-replay-thread";
    let turn = "compact-turn";
    entries.extend([
        json!({"type": "expect_outbound", "label": "start compaction", "frame":
            {"id": 4, "method": "thread/compact/start", "params": {"threadId": thread}}}),
        json!({"type": "emit_inbound", "frame": {"id": 4, "result": {}}}),
        json!({"type": "emit_inbound", "frame": {"method": "turn/started", "params":
            {"threadId": thread, "turn": {"id": turn, "status": "inProgress"}}}}),
        json!({"type": "emit_inbound", "frame": {"method": "item/started", "params":
            {"threadId": thread, "turnId": turn, "item": {"id": "compact-item", "type": "contextCompaction"}}}}),
        json!({"type": "emit_inbound", "frame": {"method": "item/completed", "params":
            {"threadId": thread, "turnId": turn, "item": {"id": "compact-item", "type": "contextCompaction"}}}}),
        json!({"type": "emit_inbound", "frame": {"method": "turn/completed", "params":
            {"threadId": thread, "turn": {"id": turn, "status": "completed"}}}}),
    ]);
    let forked = "codex-forked-thread";
    let fork_turn = "codex-forked-turn";
    entries.extend([
        json!({"type": "expect_outbound", "label": "fork at the first native turn", "frame": {
            "id": 5, "method": "thread/fork", "params": {"threadId": thread, "lastTurnId": "codex-replay-turn", "excludeTurns": true}
        }}),
        json!({"type": "emit_inbound", "frame": {"id": 5, "result": {"thread": {"id": forked}}}}),
        json!({"type": "expect_outbound", "label": "start the fork turn", "frame": {
            "id": 6, "method": "turn/start", "params": {"threadId": forked}
        }}),
        json!({"type": "emit_inbound", "frame": {"id": 6, "result": {"turn": {"id": fork_turn, "status": "inProgress"}}}}),
        json!({"type": "emit_inbound", "frame": {"method": "turn/started", "params":
            {"threadId": forked, "turn": {"id": fork_turn, "status": "inProgress"}}}}),
        json!({"type": "expect_outbound", "label": "steer the live fork turn", "frame": {
            "id": 10, "method": "turn/steer", "params": {"threadId": forked, "expectedTurnId": fork_turn}
        }}),
        json!({"type": "emit_inbound", "frame": {"id": 10, "result": {"turnId": fork_turn}}}),
        json!({"type": "expect_outbound", "label": "stop the live fork turn", "frame": {
            "id": 11, "method": "turn/interrupt", "params": {"threadId": forked, "turnId": fork_turn}
        }}),
        json!({"type": "emit_inbound", "frame": {"id": 11, "result": {}}}),
        json!({"type": "emit_inbound", "frame": {"method": "turn/completed", "params":
            {"threadId": forked, "turn": {"id": fork_turn, "status": "interrupted"}}}}),
    ]);
    entries.extend([
        json!({"type": "expect_outbound", "label": "check the history format", "frame":
            {"id": 7, "method": "thread/read", "params": {"threadId": thread, "includeTurns": false}}}),
        json!({"type": "emit_inbound", "frame": {"id": 7, "result":
            {"thread": {"id": thread, "historyMode": "paginated", "status": {"type": "idle"}}}}}),
        json!({"type": "expect_outbound", "label": "find the kept turn", "frame":
            {"id": 8, "method": "thread/turns/list", "params": {"threadId": thread, "sortDirection": "desc"}}}),
        json!({"type": "emit_inbound", "frame": {"id": 8, "result":
            {"data": [{"id": turn}, {"id": "codex-replay-turn"}], "nextCursor": null}}}),
        json!({"type": "expect_outbound", "label": "revert only the newer turn", "frame":
            {"id": 9, "method": "thread/revert", "params": {"threadId": thread, "beforeTurnId": turn}}}),
        json!({"type": "emit_inbound", "frame": {"id": 9, "result": {"thread": {"id": thread}}}}),
    ]);
    let file = scratch.join("controls.json");
    fs::write(&file, transcript.to_string())?;
    let replay = Replay::setup_with(
        &scratch,
        "own",
        &node,
        &workspace,
        file.to_str().ok_or("invalid replay path")?,
    )?;
    let (own, address) = start_own_with(&replay.base, scratch_tools(&home)).await?;
    let mut command = source_bridge(&node)?
        .env("HOME", &home)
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

    let mut socket = open(&address).await?;
    let project = json!({"type": "project.create", "commandId": "s-p-main", "projectId": "p-main",
        "title": "Codex controls", "workspaceRoot": workspace});
    let reply = call(&mut socket, 1, "projects.mutate", &project).await?;
    assert_eq!(reply["_tag"], "Success", "{reply}");
    let mut create = replay::create_thread(THREAD, "default");
    create["modelSelection"] = json!({"instanceId": INSTANCE, "model": "gpt-5.4"});
    let reply = call(&mut socket, 2, DISPATCH, &create).await?;
    assert_eq!(reply["_tag"], "Success", "{reply}");
    let mut message = replay::message(THREAD, 0);
    message["text"] = json!(PROMPT);
    let reply = call(&mut socket, 3, DISPATCH, &message).await?;
    assert_eq!(reply["_tag"], "Success", "{reply}");

    let request_id = tokio::time::timeout(Duration::from_secs(15), async {
        use rusqlite::OptionalExtension;
        loop {
            let id = own.db.read(|tx| {
                tx.query_row(
                    "SELECT runtime_request_id FROM orchestration_v2_projection_runtime_requests
                 WHERE thread_id = ?1 AND status = 'pending'",
                    [THREAD],
                    |row| row.get::<_, String>(0),
                )
                .optional()
            })?;
            if let Some(id) = id {
                break Ok::<_, rusqlite::Error>(id);
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .map_err(|_| "Codex's approval never reached the projection")??;
    let refresh = call(
        &mut socket,
        12,
        "server.refreshProviders",
        &json!({
            "instanceId": INSTANCE, "limitsOnly": true,
        }),
    )
    .await?;
    assert_eq!(refresh["_tag"], "Success", "{refresh}");
    let reply = call(
        &mut socket,
        4,
        DISPATCH,
        &json!({
            "type": "runtime-request.respond", "commandId": "codex-answer", "threadId": THREAD,
            "requestId": request_id, "decision": "decline",
        }),
    )
    .await?;
    assert_eq!(reply["_tag"], "Success", "{reply}");
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let list = own.providers.current();
            let provider = list
                .as_array()
                .into_iter()
                .flatten()
                .find(|entry| entry["instanceId"] == INSTANCE);
            if let Some(provider) = provider
                && provider["usageLimits"]["windows"][0]["usedPercent"].as_f64() == Some(38.0)
            {
                assert_eq!(
                    provider["usageLimits"]["windows"][1]["usedPercent"].as_f64(),
                    Some(51.0)
                );
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .map_err(|_| "Codex's updated quota did not reach the provider snapshot")?;
    replay::settle(own.db.path(), THREAD, 1).await;
    replay::effects_done(own.db.path(), THREAD).await;
    let mut compact = replay::message(THREAD, 1);
    compact["text"] = json!("/compact");
    let reply = call(&mut socket, 5, DISPATCH, &compact).await?;
    assert_eq!(reply["_tag"], "Success", "{reply}");
    tokio::time::timeout(Duration::from_secs(25), async {
        replay::settle(own.db.path(), THREAD, 2).await;
        replay::effects_done(own.db.path(), THREAD).await;
        let target = "t-codex-fork";
        let reply = call(&mut socket, 6, DISPATCH, &json!({
            "type": "thread.fork", "commandId": "codex-fork", "createdBy": "user", "creationSource": "web",
            "sourceThreadId": THREAD, "targetThreadId": target, "title": "Codex native fork",
            "sourcePoint": {"type": "run", "runId": format!("run:thread:{THREAD}:ordinal:1")},
        })).await?;
        assert_eq!(reply["_tag"], "Success", "{reply}");
        let reply = call(&mut socket, 7, DISPATCH, &replay::message(target, 0)).await?;
        assert_eq!(reply["_tag"], "Success", "{reply}");
        loop {
            let running = own.db.read(|tx| tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM orchestration_v2_projection_provider_turns
                 WHERE thread_id = ?1 AND json_extract(payload_json, '$.nativeTurnRef.nativeId') = ?2
                 AND json_extract(payload_json, '$.status') = 'running')", [target, fork_turn], |row| row.get::<_, bool>(0),
            ))?;
            if running { break; }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let mut steer = replay::message(target, 1);
        steer["deliveryIntent"] = json!("steer");
        let reply = call(&mut socket, 8, DISPATCH, &steer).await?;
        assert_eq!(reply["_tag"], "Success", "{reply}");
        replay::effects_done(own.db.path(), target).await;
        let reply = call(&mut socket, 9, DISPATCH, &json!({
            "type": "thread.stop", "commandId": "codex-stop", "threadId": target,
        })).await?;
        assert_eq!(reply["_tag"], "Success", "{reply}");
        replay::settle(own.db.path(), target, 1).await;
        replay::effects_done(own.db.path(), target).await;
        let watch = own.threads.dispatch(&json!({
            "type": "thread.pull-request.watch", "commandId": "rollback-watch", "threadId": THREAD,
            "host": "github.com", "repository": "example/fixture", "number": 12, "watching": true,
            "link": {"url": "https://github.com/example/fixture/pull/12", "source": "agent"},
        })).await;
        assert!(matches!(watch, tern_server_wire::Answer::Exit(Ok(_))), "{watch:?}");
        let watched = || own.db.read(|tx| tx.query_row(
            "SELECT json_extract(payload_json, '$.pullRequests[0].watch')
             FROM orchestration_v2_projection_threads WHERE thread_id = ?1",
            [THREAD],
            |row| row.get::<_, String>(0),
        ));
        let before = watched()?;
        let scope = tern_server_provider::ids::root_scope(THREAD);
        let reply = call(&mut socket, 10, DISPATCH, &json!({
            "type": "checkpoint.rollback", "commandId": "codex-rewind", "threadId": THREAD,
            "scopeId": scope, "checkpointId": tern_server_provider::ids::checkpoint(&scope, 1),
            "restoreFiles": false,
        })).await?;
        assert_eq!(reply["_tag"], "Success", "{reply}");
        replay::effects_done(own.db.path(), THREAD).await;
        assert_eq!(watched()?, before);
        replay.assert_replay_complete().await
    })
    .await
    .map_err(|_| "Codex did not finish the history replay")??;
    let statuses: (String, String) = own.db.read(|tx| {
        tx.query_row(
            "SELECT (SELECT status FROM orchestration_v2_projection_runs
                     WHERE thread_id = ?1 AND ordinal = 2),
                    (SELECT status FROM orchestration_v2_projection_context_transfers
                     WHERE target_thread_id = 't-codex-fork' AND type = 'fork')",
            [THREAD],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
    })?;
    assert_eq!(statuses, ("rolled_back".into(), "consumed".into()));
    let rows = dump(own.db.path(), &scratch, Some(TABLES))?;
    for value in ["Context compacted", forked] {
        assert!(
            rows.values().flatten().any(|row| row.contains(value)),
            "{rows:#?}"
        );
    }
    Ok(())
}
