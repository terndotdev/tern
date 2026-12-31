use super::delegated_wait::{delegate, turn};
use super::interrupt::wait_run;
use super::*;

async fn agent(own: &Own, address: &str, id: &str) -> TestResult<McpClient> {
    let (token, _) = own
        .turns
        .mcp
        .issue(id, fake_provider::INSTANCE, false, false, false);
    let mut client = McpClient::new(port(address)?, &token);
    client.open().await?;
    Ok(client)
}

async fn wait(client: &mut McpClient, input: &Value) -> TestResult<Value> {
    Ok(success(
        &client
            .invoke("tern_thread_wait", input.clone(), &[])
            .await?,
    )
    .clone())
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_owner_gets_a_wake_hint_on_child_timeout() -> TestResult {
    let base = tempfile::tempdir().unwrap();
    let (own, address) = start_own_with(base.path(), scratch_tools(base.path())).await?;
    let mut turns = fake_provider::controlled(&own);
    let mut socket = open(&address).await?;
    project(&mut socket, base.path(), "p-main", "Delegation").await?;
    for id in ["parent", "unrelated"] {
        dispatch(&mut socket, thread(id, "p-main", id)).await?;
    }
    dispatch(&mut socket, replay::message("parent", 1)).await?;
    let parent = turn(&mut turns, "parent").await?;
    let original = wait_run(&own, "parent", 1, "running").await?;
    let child = delegate(&own, &original, "child").await?;
    let first = turn(&mut turns, &child).await?;
    let run = wait_run(&own, &child, 1, "running").await?;
    let mut owner = agent(&own, &address, "parent").await?;
    let mut other = agent(&own, &address, "unrelated").await?;
    let mut external = read_only_client(&own, port(&address)?)?;
    external.open().await?;
    let mut input = json!({"threadId": child, "timeoutMs": 5});
    let timeout =
        json!({"threadId": child, "runId": run["id"], "status": "running", "timedOut": true});
    let mut hinted = timeout.clone();
    hinted["next"] = json!(
        "Completion wakes this thread. Do not wait on it or poll it. Continue other work, and end your turn when none is left."
    );
    let ordinary = wait(&mut owner, &input).await?;
    assert_eq!(wait(&mut other, &input).await?, timeout);
    assert_eq!(wait(&mut external, &input).await?, timeout);
    input["untilDelegatedWorkSettled"] = json!(true);
    input["runId"] = run["id"].clone();
    let opted_in = wait(&mut owner, &input).await?;
    assert_eq!(wait(&mut other, &input).await?, timeout);
    assert_eq!(ordinary, hinted);
    assert_eq!(opted_in, hinted);

    check_requests(&own, &mut owner, &input, &timeout, &hinted).await?;
    check_task_state(&own, &mut owner, &input, &timeout, &hinted).await?;

    first.finish("completed").await?;
    wait_run(&own, &child, 1, "completed").await?;
    input["timeoutMs"] = json!(PATIENCE.as_millis());
    let settled = wait(&mut owner, &input).await?;
    assert_eq!(settled["timedOut"], false);
    assert_eq!(settled["resultRun"]["runId"], run["id"]);
    assert!(settled.get("next").is_none());
    parent.finish("completed").await?;
    wait_run(&own, "parent", 1, "completed").await?;
    Ok(())
}

// Keep the fake provider running while varying the projections seen by the wait.
async fn check_requests(
    own: &Own,
    owner: &mut McpClient,
    input: &Value,
    timeout: &Value,
    hinted: &Value,
) -> TestResult {
    let child = input["threadId"]
        .as_str()
        .ok_or("wait input has no thread id")?;
    let live = json!({"type": "live", "providerSessionId": "synthetic"});
    for (capability, expected) in [(live, timeout), (json!({"type": "message"}), hinted)] {
        let request = json!({
            "id": "question", "nodeId": "node", "providerTurnId": null, "nativeRequestRef": null,
            "kind": "user_input", "status": "pending", "responseCapability": capability,
            "createdAt": "2026-01-01T00:00:00.000Z", "resolvedAt": null
        });
        own.db.write::<_, rusqlite::Error>(|tx| {
            tx.execute(
                "INSERT OR REPLACE INTO orchestration_v2_projection_runtime_requests
                 (runtime_request_id, thread_id, node_id, kind, status, created_at, payload_json)
                 VALUES ('question', ?1, 'node', 'user_input', 'pending', '2026-01-01T00:00:00.000Z', ?2)",
                [child, &request.to_string()],
            )
        })?;
        assert_eq!(&wait(owner, input).await?, expected);
    }
    // An approval is told with the run whose node asked for it.
    let run = wait_run(own, child, 1, "running").await?;
    let node = run["rootNodeId"].as_str().ok_or("the run has no root")?;
    let approval = json!({
        "id": "question", "nodeId": node, "kind": "command", "status": "pending",
        "responseCapability": {"type": "live"}, "createdAt": "2026-01-01T00:00:00.000Z",
    });
    own.db.write::<_, rusqlite::Error>(|tx| {
        tx.execute(
            "UPDATE orchestration_v2_projection_runtime_requests SET node_id = ?1, kind = 'command',
             payload_json = ?2 WHERE runtime_request_id = 'question'",
            [node, &approval.to_string()],
        )
    })?;
    let task = tern_server_provider::ids::delegated_task_node("child");
    let status = owner
        .invoke("task_status", json!({"taskId": task}), &[])
        .await?;
    assert_eq!(
        success(&status)["pendingApproval"],
        json!({"requestId": "question", "kind": "command", "runId": run["id"]})
    );
    own.db.write::<_, rusqlite::Error>(|tx| {
        tx.execute("DELETE FROM orchestration_v2_projection_runtime_requests WHERE runtime_request_id = 'question'", [])
    })?;
    Ok(())
}

async fn check_task_state(
    own: &Own,
    owner: &mut McpClient,
    input: &Value,
    timeout: &Value,
    hinted: &Value,
) -> TestResult {
    let id = tern_server_provider::ids::delegated_task_node("child");
    let task = own
        .threads
        .delegated_task("parent", &id)?
        .ok_or("missing delegated child")?["task"]
        .clone();
    let set = |value: &Value| {
        own.db.write::<_, rusqlite::Error>(|tx| {
            tx.execute(
                "UPDATE orchestration_v2_projection_subagents SET payload_json = ?1 WHERE subagent_id = ?2",
                [&value.to_string(), &id],
            )
        })
    };
    let mut disposed = task.clone();
    disposed["completionDelivery"] = json!({"state": "disposed"});
    set(&disposed)?;
    assert_eq!(&wait(owner, input).await?, timeout);
    let mut finished = task.clone();
    finished["result"] = json!({"status": "completed"});
    set(&finished)?;
    assert_eq!(&wait(owner, input).await?, timeout);
    set(&task)?;

    // A tagged run takes precedence over the original fork, even for a different task.
    let run = wait_run(
        own,
        input["threadId"]
            .as_str()
            .ok_or("wait input has no thread id")?,
        1,
        "running",
    )
    .await?;
    let run_id = run["id"].as_str().ok_or("missing fixture run id")?;
    let set_run = |value: &Value| -> TestResult {
        let status = value["status"]
            .as_str()
            .ok_or("missing fixture run status")?;
        own.db.write::<_, rusqlite::Error>(|tx| {
            tx.execute(
                "UPDATE orchestration_v2_projection_runs SET payload_json = ?1, status = ?2
                 WHERE run_id = ?3",
                [&value.to_string(), status, run_id],
            )
        })?;
        Ok(())
    };
    let mut tagged = run.clone();
    tagged["delegatedTaskId"] = json!("another-task");
    set_run(&tagged)?;
    assert_eq!(&wait(owner, input).await?, timeout);
    tagged["delegatedTaskId"] = json!(id);
    set_run(&tagged)?;
    assert_eq!(&wait(owner, input).await?, hinted);
    tagged["status"] = json!("waiting");
    set_run(&tagged)?;
    let mut waiting = timeout.clone();
    waiting["status"] = json!("waiting");
    assert_eq!(wait(owner, input).await?, waiting);
    set_run(&run)?;
    Ok(())
}
