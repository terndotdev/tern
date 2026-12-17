use super::delegated_wait::{delegate, turn};
use super::interrupt::wait_run;
use super::*;

async fn parent_client(own: &Own, address: &str) -> TestResult<McpClient> {
    let (token, _) = own
        .turns
        .mcp
        .issue("parent", fake_provider::INSTANCE, false, false, false);
    let mut client = McpClient::new(port(address)?, &token);
    client.open().await?;
    Ok(client)
}

async fn status(client: &mut McpClient) -> TestResult<Value> {
    let task = tern_server_provider::ids::delegated_task_node("child");
    let response = client
        .invoke("task_status", json!({"taskId": task}), &[])
        .await?;
    Ok(success(&response).clone())
}

fn pending(result: &Value, state: &str) {
    assert_eq!(result["workState"], state, "{result}");
    assert_eq!(result["status"], "running");
    assert!(result["summary"].is_null());
    assert!(result["resultContextTransferId"].is_null());
    assert!(result["next"].is_string());
}

#[tokio::test(flavor = "multi_thread")]
async fn task_status_waits_for_a_grandchild_and_its_wake() -> TestResult {
    let base = tempfile::tempdir().unwrap();
    let (own, address) = start_own_with(base.path(), scratch_tools(base.path())).await?;
    let mut turns = fake_provider::controlled(&own);
    let mut socket = open(&address).await?;
    project(&mut socket, base.path(), "p-main", "Delegation").await?;
    dispatch(&mut socket, thread("parent", "p-main", "Parent")).await?;
    dispatch(&mut socket, replay::message("parent", 1)).await?;
    let parent = turn(&mut turns, "parent").await?;
    let original = wait_run(&own, "parent", 1, "running").await?;
    let child = delegate(&own, &original, "child").await?;
    let first = turn(&mut turns, &child).await?;
    let child_run = wait_run(&own, &child, 1, "running").await?;
    let leaf = delegate(&own, &child_run, "leaf").await?;
    let last = turn(&mut turns, &leaf).await?;
    wait_run(&own, &leaf, 1, "running").await?;
    let mut client = parent_client(&own, &address).await?;
    pending(&status(&mut client).await?, "working");
    first.finish("completed").await?;
    wait_run(&own, &child, 1, "completed").await?;
    let waiting = status(&mut client).await?;
    pending(&waiting, "waiting_for_children");
    assert_eq!(waiting["latestTerminalRunId"], child_run["id"]);
    assert_eq!(waiting["hasPendingChildRuns"], false);

    check_delivery_and_background(&own, &child, &mut client).await?;
    last.finish("failed").await?;
    let wake = turn(&mut turns, &child).await?;
    let second = wait_run(&own, &child, 2, "running").await?;
    let working = status(&mut client).await?;
    pending(&working, "working");
    assert_eq!(working["hasPendingChildRuns"], true);
    wake.finish("failed").await?;
    wait_run(&own, &child, 2, "failed").await?;
    // The wake's terminal event precedes delivery and finalization.
    let task = tern_server_provider::ids::delegated_task_node("child");
    let record = || {
        own.threads
            .delegated_task("parent", &task)
            .unwrap()
            .unwrap()
    };
    let mut changes = own.db.changes();
    tokio::time::timeout(Duration::from_secs(10), async {
        while record()["task"]["result"].is_null() {
            changes.changed().await.unwrap();
        }
    })
    .await
    .expect("the wake delivered the leaf and finalized the task");
    let done = status(&mut client).await?;
    assert_eq!(
        record()["task"]["completionDelivery"]["state"],
        "acknowledged"
    );
    assert_eq!(done["workState"], "result_available", "{done}");
    assert_eq!(done["status"], "failed");
    assert_eq!(done["childRunId"], child_run["id"]);
    assert_eq!(done["latestTerminalRunId"], second["id"]);
    assert!(done.get("next").is_none());
    parent.finish("completed").await?;
    wait_run(&own, "parent", 1, "completed").await?;

    // Reopening a saved result must not fall back to the successful first run.
    let restored = tempfile::tempdir().unwrap();
    let data = restored.path().join("userdata");
    std::fs::create_dir(&data).unwrap();
    let path = data.join(own.db.path().file_name().unwrap());
    let source = rusqlite::Connection::open_with_flags(
        own.db.path(),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    source
        .execute("VACUUM INTO ?1", [path.to_str().unwrap()])
        .unwrap();
    let (reopened, address) =
        start_own_with(restored.path(), scratch_tools(restored.path())).await?;
    let mut reader = parent_client(&reopened, &address).await?;
    let saved = status(&mut reader).await?;
    assert_eq!(saved["status"], "failed");
    assert_eq!(saved["workState"], "result_available");
    assert_eq!(saved["latestTerminalRunId"], second["id"]);
    Ok(())
}

// Hold the fake leaf's turn open and supply the short-lived projections between
// completion and wake dispatch, without racing the event follower.
async fn check_delivery_and_background(
    own: &Own,
    child: &str,
    client: &mut McpClient,
) -> TestResult {
    let leaf = tern_server_provider::ids::delegated_task_node("leaf");
    let original = own
        .threads
        .delegated_task(child, &leaf)?
        .ok_or("missing delegated leaf")?["task"]
        .clone();
    let set = |task: &Value, background: Value| {
        own.db
            .write::<_, rusqlite::Error>(|tx| {
                assert_eq!(
                    tx.execute(
                        "UPDATE orchestration_v2_projection_subagents SET payload_json = ?1
                         WHERE thread_id = ?2 AND subagent_id = ?3",
                        [&task.to_string(), child, &leaf],
                    )?,
                    1
                );
                assert_eq!(
                    tx.execute(
                        "UPDATE orchestration_v2_projection_provider_threads
                         SET payload_json = json_set(payload_json, '$.pendingBackgroundTasks', json(?1))
                         WHERE thread_id = ?2",
                        [&background.to_string(), child],
                    )?,
                    1
                );
                Ok(())
            })
    };
    let mut finished = original.clone();
    finished["status"] = json!("completed");
    finished["result"] = json!("Done");
    for state in ["pending", "claimed"] {
        finished["completionDelivery"] = json!({"state":state});
        set(&finished, json!([]))?;
        pending(&status(client).await?, "waiting_for_children");
    }
    finished["completionDelivery"] = json!({"state":"delivered"});
    for task in [
        json!({"kind":"command","awaited":true}),
        json!({"kind":"background_task"}),
    ] {
        set(&finished, json!([task]))?;
        pending(&status(client).await?, "waiting_for_children");
    }
    set(&original, json!([]))?;
    let task = tern_server_provider::ids::delegated_task_node("child");
    let record = own
        .threads
        .delegated_task("parent", &task)?
        .ok_or("missing delegated child")?;
    assert_ne!(
        record["task"]["completionDelivery"]["state"],
        "acknowledged"
    );
    Ok(())
}
