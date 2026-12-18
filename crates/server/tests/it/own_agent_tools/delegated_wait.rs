use super::interrupt::wait_run;
use super::*;
use fake_provider::Turn;
use tern_server_threads::threads::delegation::Cancellation;
use tokio::sync::mpsc::UnboundedReceiver;

const WAIT: &str = "tern_thread_wait";

pub(super) async fn turn(
    turns: &mut UnboundedReceiver<Turn>,
    thread: &str,
) -> crate::common::TestResult<Turn> {
    let turn = tokio::time::timeout(Duration::from_secs(10), turns.recv())
        .await
        .map_err(|_| format!("timed out waiting for turn for {thread}"))?
        .ok_or_else(|| format!("fake provider closed before turn for {thread}"))?;
    assert_eq!(turn.thread, thread);
    Ok(turn)
}

pub(super) async fn delegate(
    own: &Own,
    parent: &Value,
    command: &str,
) -> crate::common::TestResult<String> {
    let delegated = own
        .threads
        .delegate(&json!({
            "commandId": command, "parentThreadId": parent["threadId"],
            "parentRunId": parent["id"], "parentNodeId": parent["rootNodeId"],
            "task": "Check a synthetic change", "title": "Check",
            "modelSelection": fake_provider::selection(),
            "runtimeMode": "approval-required", "interactionMode": "default",
            "completionWake": "always",
        }))
        .await
        .map_err(|error| format!("delegate {command}: {error:?}"))?;
    Ok(delegated.child_thread_id)
}

#[tokio::test(flavor = "multi_thread")]
async fn nested_work_waits_for_both_wakes_and_keeps_the_original_run() -> crate::common::TestResult
{
    let base = tempfile::tempdir().unwrap();
    let (own, address) = start_own_with(base.path(), scratch_tools(base.path())).await?;
    let mut turns = fake_provider::controlled(&own);
    let mut socket = open(&address).await?;
    project(&mut socket, base.path(), "p-main", "Delegation").await?;
    for id in ["parent", "idle"] {
        dispatch(&mut socket, thread(id, "p-main", id)).await?;
    }
    let mut reader = read_only_client(&own, port(&address)?)?;
    reader.open().await?;
    let idle = reader
        .invoke(
            WAIT,
            json!({"threadId": "idle", "untilDelegatedWorkSettled": true}),
            &[],
        )
        .await?;
    assert_eq!(
        success(&idle),
        &json!({"threadId": "idle", "runId": null, "status": "idle", "timedOut": false})
    );

    dispatch(&mut socket, replay::message("parent", 1)).await?;
    let parent = turn(&mut turns, "parent").await?;
    let original = wait_run(&own, "parent", 1, "running").await?;
    let child = delegate(&own, &original, "child").await?;
    let first = turn(&mut turns, &child).await?;
    let child_run = wait_run(&own, &child, 1, "running").await?;
    let leaf = delegate(&own, &child_run, "leaf").await?;
    let last = turn(&mut turns, &leaf).await?;
    wait_run(&own, &leaf, 1, "running").await?;
    parent.finish("completed").await?;
    first.finish("completed").await?;
    wait_run(&own, "parent", 1, "completed").await?;
    wait_run(&own, &child, 1, "completed").await?;

    let mut input = json!({"threadId": "parent", "runId": original["id"], "timeoutMs": 5});
    let ordinary = reader.invoke(WAIT, input.clone(), &[]).await?;
    let mut expected = json!({"threadId": "parent", "runId": original["id"], "status": "completed", "timedOut": false});
    assert_eq!(success(&ordinary), &expected);
    input["untilDelegatedWorkSettled"] = json!(true);
    let mut foreign = input.clone();
    foreign["runId"] = child_run["id"].clone();
    let rejected = reader.invoke(WAIT, foreign, &[]).await?;
    assert_eq!(rejected["result"]["isError"], true, "{rejected}");
    expected["timedOut"] = json!(true);
    let pending = reader.invoke(WAIT, input.clone(), &[]).await?;
    assert_eq!(success(&pending), &expected);

    last.finish("failed").await?;
    let child_wake = turn(&mut turns, &child).await?;
    wait_run(&own, &child, 2, "running").await?;
    let pending = reader.invoke(WAIT, input.clone(), &[]).await?;
    assert_eq!(success(&pending), &expected);
    child_wake.finish("completed").await?;
    let wake = turn(&mut turns, "parent").await?;
    let answer = wait_run(&own, "parent", 2, "running").await?;
    let pending = reader.invoke(WAIT, input.clone(), &[]).await?;
    assert_eq!(success(&pending), &expected);

    input["timeoutMs"] = json!(10_000);
    let (settled, finished) =
        tokio::join!(reader.invoke(WAIT, input, &[]), wake.finish("completed"));
    finished?;
    let settled = settled?;
    expected["timedOut"] = json!(false);
    expected["resultRun"] = json!({"runId": answer["id"], "status": "completed"});
    assert_eq!(success(&settled), &expected);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn cancelling_a_task_releases_the_wait_without_a_wake() -> crate::common::TestResult {
    let base = tempfile::tempdir().unwrap();
    let (own, address) = start_own_with(base.path(), scratch_tools(base.path())).await?;
    let mut turns = fake_provider::controlled(&own);
    let mut socket = open(&address).await?;
    project(&mut socket, base.path(), "p-main", "Cancellation").await?;
    dispatch(&mut socket, thread("parent", "p-main", "Parent")).await?;
    dispatch(&mut socket, replay::message("parent", 1)).await?;
    let parent = turn(&mut turns, "parent").await?;
    let original = wait_run(&own, "parent", 1, "running").await?;
    let child = delegate(&own, &original, "cancel-me").await?;
    let _child_turn = turn(&mut turns, &child).await?;
    wait_run(&own, &child, 1, "running").await?;
    let (unbound, _) = own
        .turns
        .mcp
        .issue("parent", fake_provider::INSTANCE, false, false, false);
    let mut other = McpClient::new(port(&address)?, &unbound);
    other.open().await?;
    let prepared = own.turns.mcp.session("parent").unwrap();
    let token = prepared
        .authorization_header
        .strip_prefix("Bearer ")
        .unwrap();
    let mut agent = McpClient::new(port(&address)?, token);
    agent.open().await?;
    parent.finish("completed").await?;
    wait_run(&own, "parent", 1, "completed").await?;
    let mut input =
        json!({"threadId": "parent", "untilDelegatedWorkSettled": true, "timeoutMs": 5});
    let pending = agent.invoke(WAIT, input.clone(), &[]).await?;
    assert_eq!(success(&pending)["timedOut"], true);

    let task = tern_server_provider::ids::delegated_task_node("cancel-me");
    let before = own.threads.delegated_task("parent", &task)?;
    let denied = other
        .invoke("task_cancel", json!({"taskId":task}), &[])
        .await?;
    assert_eq!(refusal(&denied)?["code"], "capability_denied");
    assert_eq!(own.threads.delegated_task("parent", &task)?, before);
    let cancelled = agent
        .invoke("task_cancel", json!({"taskId": task}), &[])
        .await?;
    assert_eq!(success(&cancelled)["taskId"], task);
    input["timeoutMs"] = json!(10_000);
    let settled = agent.invoke(WAIT, input, &[]).await?;
    assert_eq!(
        success(&settled),
        &json!({
            "threadId": "parent", "runId": original["id"], "status": "completed",
            "timedOut": false, "resultRun": {"runId": original["id"], "status": "completed"},
        })
    );
    let records = own
        .threads
        .delegated_task("parent", &task)
        .unwrap()
        .unwrap();
    assert_eq!(records["task"]["completionDelivery"]["state"], "disposed");
    replay::effects_done(own.db.path(), &child).await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn task_cancel_checks_the_whole_tree_before_stopping_any_thread() -> TestResult {
    let base = tempfile::tempdir().unwrap();
    let (own, address) = start_own_with(base.path(), scratch_tools(base.path())).await?;
    let mut turns = fake_provider::controlled(&own);
    let mut socket = open(&address).await?;
    project(&mut socket, base.path(), "p-main", "Cancellation").await?;
    dispatch(&mut socket, thread("parent", "p-main", "Parent")).await?;
    dispatch(&mut socket, replay::message("parent", 1)).await?;
    let parent = turn(&mut turns, "parent").await?;
    let original = wait_run(&own, "parent", 1, "running").await?;
    let child = delegate(&own, &original, "child").await?;
    let _child = turn(&mut turns, &child).await?;
    let child_run = wait_run(&own, &child, 1, "running").await?;
    let leaf = delegate(&own, &child_run, "leaf").await?;
    let _leaf = turn(&mut turns, &leaf).await?;
    let leaf_run = wait_run(&own, &leaf, 1, "running").await?;
    let deep = delegate(&own, &leaf_run, "deep").await?;
    let _deep = turn(&mut turns, &deep).await?;
    wait_run(&own, &deep, 1, "running").await?;
    let deepest = tern_server_provider::ids::delegated_task_node("deep");
    let prepared = own.turns.mcp.session("parent").unwrap();
    let token = prepared
        .authorization_header
        .strip_prefix("Bearer ")
        .unwrap();
    let mut agent = McpClient::new(port(&address)?, token);
    agent.open().await?;
    let task = tern_server_provider::ids::delegated_task_node("child");
    let nested = tern_server_provider::ids::delegated_task_node("leaf");
    let input = json!({"taskId": task, "clientRequestId": "cancel-tree"});
    let snapshot = || {
        [
            own.threads
                .delegated_task(&leaf, &deepest)
                .unwrap()
                .unwrap(),
            own.threads
                .delegated_task("parent", &task)
                .unwrap()
                .unwrap(),
            own.threads
                .delegated_task(&child, &nested)
                .unwrap()
                .unwrap(),
        ]
    };

    let request = |limit| Cancellation {
        caller: own.turns.mcp.resolve(token).unwrap().0,
        limit,
        key: "stale-cancel".into(),
        reason: "Stop".into(),
        task_id: task.clone(),
        child_id: child.clone(),
        child_run_id: child_run["id"].as_str().unwrap().into(),
    };
    let (wide, _) = own
        .threads
        .cancellation_modes("parent", &child)
        .await
        .unwrap();

    // Raising the direct child's runtime must leave even its lower-mode delegate running.
    // Seed the stored mode directly because the desktop refuses to detach a busy session.
    let runtime = |mode: &str| {
        own.db
            .write(|tx| {
                tx.execute(
                    "UPDATE orchestration_v2_projection_threads \
                     SET payload_json = json_set(payload_json, '$.runtimeMode', ?1) WHERE thread_id = ?2",
                    [mode, &child],
                )
            })
            .unwrap()
    };
    assert_eq!(runtime("full-access"), 1);
    let before = snapshot();
    let denied = agent.invoke("task_cancel", input.clone(), &[]).await?;
    assert_eq!(refusal(&denied)?["code"], "runtime_mode_escalation_denied");
    assert_eq!(snapshot(), before);

    // Only the deepest thread now exceeds the parent's interaction mode.
    assert_eq!(runtime("approval-required"), 1);
    for id in ["parent", &child, &leaf] {
        dispatch(
            &mut socket,
            json!({
                "type": "thread.interaction-mode.set", "commandId": format!("plan-{id}"),
                "threadId": id, "interactionMode": "plan",
            }),
        )
        .await?;
    }
    let before = snapshot();
    // A caller narrowed after preflight cannot use its stale default-mode authority.
    let error = own
        .threads
        .cancel_delegated_task(request(wide))
        .await
        .unwrap_err();
    assert_eq!(error.code, "interaction_mode_escalation_denied");
    assert_eq!(snapshot(), before);
    let denied = agent.invoke("task_cancel", input.clone(), &[]).await?;
    assert_eq!(
        refusal(&denied)?["code"],
        "interaction_mode_escalation_denied"
    );
    assert_eq!(snapshot(), before);

    dispatch(
        &mut socket,
        json!({
            "type": "thread.interaction-mode.set", "commandId": "plan-deep",
            "threadId": deep, "interactionMode": "plan",
        }),
    )
    .await?;
    // Hold the checked limit and change the leaf before the first stop is dispatched.
    let (limit, targets) = own
        .threads
        .cancellation_modes("parent", &child)
        .await
        .unwrap();
    assert_eq!(targets, vec![limit.clone(); 3]);
    dispatch(
        &mut socket,
        json!({
            "type": "thread.interaction-mode.set", "commandId": "raise-deep",
            "threadId": deep, "interactionMode": "default",
        }),
    )
    .await?;
    let before = snapshot();
    let error = own
        .threads
        .cancel_delegated_task(request(limit.clone()))
        .await
        .unwrap_err();
    assert_eq!(error.code, "interaction_mode_escalation_denied");
    assert_eq!(snapshot(), before);

    // Broadening the caller after preflight must not broaden the request.
    dispatch(
        &mut socket,
        json!({
            "type":"thread.interaction-mode.set", "commandId":"broaden-parent",
            "threadId":"parent", "interactionMode":"default",
        }),
    )
    .await?;
    let error = own
        .threads
        .cancel_delegated_task(request(limit))
        .await
        .unwrap_err();
    assert_eq!(error.code, "interaction_mode_escalation_denied");
    assert_eq!(snapshot(), before);
    dispatch(
        &mut socket,
        json!({
            "type": "thread.interaction-mode.set", "commandId": "restore-deep",
            "threadId": deep, "interactionMode": "plan",
        }),
    )
    .await?;
    // Refuse the final delivery receipt after all three stops have written their events.
    // A retry with the same request id must still perform all of the stops.
    own.db
        .write(|tx| {
            tx.execute_batch(
                "CREATE TEMP TRIGGER fail_disposal BEFORE INSERT ON orchestration_command_receipts
                 WHEN NEW.command_type = 'delegated_task.completion-delivery.dispose'
                 BEGIN SELECT RAISE(ABORT, 'synthetic disposal failure'); END;",
            )
        })
        .unwrap();
    let before = snapshot();
    let denied = agent.invoke("task_cancel", input.clone(), &[]).await?;
    assert_eq!(refusal(&denied)?["code"], "orchestration_error");
    assert_eq!(snapshot(), before);
    let interrupted = own
        .db
        .read(|tx| {
            tx.prepare_cached(
        "SELECT 1 FROM orchestration_v2_effect_outbox WHERE effect_type = 'provider-turn.interrupt'"
    )?.exists([])
        })
        .unwrap();
    assert!(!interrupted);
    own.db
        .write(|tx| tx.execute_batch("DROP TRIGGER fail_disposal"))
        .unwrap();

    let cancelled = agent.invoke("task_cancel", input, &[]).await?;
    assert_eq!(success(&cancelled)["status"], "cancel_requested");
    wait_run(&own, &child, 1, "interrupted").await?;
    wait_run(&own, &leaf, 1, "interrupted").await?;
    wait_run(&own, &deep, 1, "interrupted").await?;
    parent.finish("completed").await?;
    wait_run(&own, "parent", 1, "completed").await?;
    // An interrupt can settle the run before its checkpoint and cleanup effects finish.
    for thread in [&deep[..], &leaf, &child, "parent"] {
        replay::effects_done(own.db.path(), thread).await;
    }
    assert_eq!(
        snapshot()[1]["task"]["completionDelivery"]["state"],
        "disposed"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn cancellation_needs_the_current_bound_credential_even_while_idle() -> TestResult {
    let base = tempfile::tempdir().unwrap();
    let (own, address) = start_own_with(base.path(), scratch_tools(base.path())).await?;
    let mut turns = fake_provider::controlled(&own);
    let mut socket = open(&address).await?;
    project(&mut socket, base.path(), "p-main", "Ownership").await?;
    dispatch(&mut socket, thread("parent", "p-main", "Parent")).await?;
    dispatch(&mut socket, replay::message("parent", 1)).await?;
    let parent = turn(&mut turns, "parent").await?;
    let original = wait_run(&own, "parent", 1, "running").await?;
    let child = delegate(&own, &original, "owned").await?;
    let _child = turn(&mut turns, &child).await?;
    let run = wait_run(&own, &child, 1, "running").await?;
    parent.finish("completed").await?;
    wait_run(&own, "parent", 1, "completed").await?;
    let task = tern_server_provider::ids::delegated_task_node("owned");
    let prepared = own.turns.mcp.session("parent").unwrap();
    let token = prepared
        .authorization_header
        .strip_prefix("Bearer ")
        .unwrap();
    let (limit, _) = own
        .threads
        .cancellation_modes("parent", &child)
        .await
        .unwrap();
    let request = Cancellation {
        caller: own.turns.mcp.resolve(token).unwrap().0,
        limit,
        task_id: task.clone(),
        child_id: child,
        child_run_id: run["id"].as_str().unwrap().into(),
        key: "in-flight".into(),
        reason: "Stop".into(),
    };
    let snapshot = || {
        own.threads
            .delegated_task("parent", &task)
            .unwrap()
            .unwrap()
    };
    let before = snapshot();
    let (unbound, _) = own
        .turns
        .mcp
        .issue("parent", fake_provider::INSTANCE, false, false, false);
    let mut agent = McpClient::new(port(&address)?, &unbound);
    agent.open().await?;
    let denied = agent
        .invoke("task_cancel", json!({"taskId": task}), &[])
        .await?;
    assert_eq!(refusal(&denied)?["code"], "capability_denied");
    assert_eq!(snapshot(), before);

    // The same authenticated request must be checked against the current thread.
    let stored: String = own
        .db
        .read(|tx| {
            tx.query_row(
        "SELECT payload_json FROM orchestration_v2_projection_threads WHERE thread_id = 'parent'",
        [], |row| row.get(0),
    )
        })
        .unwrap();
    let set_parent = |payload: &str| {
        own.db.write(|tx| tx.execute(
            "UPDATE orchestration_v2_projection_threads SET payload_json = ?1 WHERE thread_id = 'parent'",
            [payload],
        )).unwrap()
    };
    for (field, value) in [
        ("archivedAt", json!("2026-12-12T00:00:00.000Z")),
        ("deletedAt", json!("2026-12-12T00:00:00.000Z")),
        ("activeProviderThreadId", json!("replaced")),
    ] {
        let mut parent: Value = serde_json::from_str(&stored).unwrap();
        parent[field] = value;
        assert_eq!(set_parent(&parent.to_string()), 1);
        let error = own
            .threads
            .cancel_delegated_task(request.clone())
            .await
            .unwrap_err();
        assert_eq!(error.code, "capability_denied", "{field}");
        assert_eq!(snapshot(), before);
    }
    assert_eq!(set_parent(&stored), 1);

    // Detachment can reach the database before the provider process releases its token.
    let detached = own.db.write(|tx| tx.execute(
        "DELETE FROM orchestration_v2_projection_provider_session_bindings WHERE thread_id = 'parent'",
        [],
    )).unwrap();
    assert_eq!(detached, 1);
    let error = own
        .threads
        .cancel_delegated_task(request.clone())
        .await
        .unwrap_err();
    assert_eq!(error.code, "capability_denied");
    assert_eq!(snapshot(), before);
    let attached = own.db.write(|tx| tx.execute(
        "INSERT INTO orchestration_v2_projection_provider_session_bindings (thread_id, provider_session_id)
         SELECT thread_id, json_extract(payload_json, '$.providerSessionId')
         FROM orchestration_v2_projection_provider_threads WHERE thread_id = 'parent'",
        [],
    )).unwrap();
    assert_eq!(attached, 1);

    // The route already authenticated the request when the provider session was replaced.
    own.turns
        .mcp
        .prepare(&tern_server_mcp::Prepare {
            thread_id: "parent",
            provider_instance_id: fake_provider::INSTANCE,
            subagent: false,
            device: false,
            mac_app: false,
            background_wait: true,
        })
        .unwrap();
    let error = own
        .threads
        .cancel_delegated_task(request.clone())
        .await
        .unwrap_err();
    assert_eq!(error.code, "capability_denied");
    assert_eq!(snapshot(), before);
    own.turns.mcp.revoke_thread("parent");
    let error = own
        .threads
        .cancel_delegated_task(request)
        .await
        .unwrap_err();
    assert_eq!(error.code, "capability_denied");
    assert_eq!(snapshot(), before);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_running_child_can_queue_more_work_for_its_task() -> TestResult {
    let base = tempfile::tempdir()?;
    let (own, address) = start_own_with(base.path(), scratch_tools(base.path())).await?;
    let mut turns = fake_provider::controlled(&own);
    let mut socket = open(&address).await?;
    project(&mut socket, base.path(), "p-main", "Self queue").await?;
    dispatch(&mut socket, thread("parent", "p-main", "Parent")).await?;
    dispatch(&mut socket, replay::message("parent", 1)).await?;
    let parent = turn(&mut turns, "parent").await?;
    let original = wait_run(&own, "parent", 1, "running").await?;
    let child = delegate(&own, &original, "self").await?;
    let first = turn(&mut turns, &child).await?;
    wait_run(&own, &child, 1, "running").await?;
    let task = tern_server_provider::ids::delegated_task_node("self");
    let client = |id: &str| -> TestResult<McpClient> {
        let session = own.turns.mcp.session(id).ok_or("missing test session")?;
        let token = session
            .authorization_header
            .strip_prefix("Bearer ")
            .ok_or("no fake bearer")?;
        Ok(McpClient::new(port(&address)?, token))
    };
    let mut caller = client("parent")?;
    caller.open().await?;
    let mut worker = client(&child)?;
    worker.open().await?;
    let input = json!({"threadId":child,"message":"Check the next file","mode":"queue","clientRequestId":"self"});
    let refused = caller
        .invoke("tern_thread_send", input.clone(), &[])
        .await?;
    assert_eq!(refused["result"]["isError"], true);
    let queued = worker
        .invoke("tern_thread_send", input.clone(), &[])
        .await?;
    let queued_id = success(&queued)["runId"].clone();
    assert_eq!(success(&queued)["delivery"], "queued");
    assert_eq!(wait_run(&own, &child, 2, "queued").await?["id"], queued_id);
    let replay = worker.invoke("tern_thread_send", input, &[]).await?;
    assert_eq!(success(&replay)["runId"], queued_id);
    first.finish("completed").await?;
    let second = turn(&mut turns, &child).await?;
    wait_run(&own, &child, 2, "running").await?;
    let records = own
        .threads
        .delegated_task_status("parent", &task)?
        .ok_or("missing task")?;
    assert_eq!(records["workState"], "working");
    assert!(records["task"]["result"].is_null());
    assert_eq!(records["runs"].as_array().unwrap().len(), 2);
    parent.finish("completed").await?;
    wait_run(&own, "parent", 1, "completed").await?;
    second.finish("completed").await?;
    let wake = turn(&mut turns, "parent").await?;
    let records = own
        .threads
        .delegated_task_status("parent", &task)?
        .ok_or("missing result")?;
    assert_eq!(records["task"]["status"], "completed");
    assert!(
        records["transfers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|transfer| transfer["type"] == "subagent_result"
                && transfer["sourcePoint"]["runId"] == queued_id)
    );
    wake.finish("completed").await?;
    wait_run(&own, "parent", 2, "completed").await?;
    replay::effects_done(own.db.path(), "parent").await;
    Ok(())
}
