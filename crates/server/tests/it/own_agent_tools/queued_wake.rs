//! Cancelling a queued completion dismisses its results without stopping the task or its siblings.

use super::delegated_wait::{delegate, turn};
use super::interrupt::wait_run;
use super::*;
use tern_server_provider::ids;

fn cancel(id: &str, wake: &Value) -> Value {
    json!({"type":"queued-run.cancel", "commandId":id, "threadId":"parent", "runId":wake["id"]})
}

fn task(own: &Own, id: &str) -> TestResult<Value> {
    let record = own
        .threads
        .delegated_task("parent", &ids::delegated_task_node(id))?
        .ok_or_else(|| format!("missing delegated task {id}"))?;
    Ok(record["task"].clone())
}

fn message(own: &Own, run: &Value) -> TestResult<Value> {
    let id = run["userMessageId"]
        .as_str()
        .ok_or("run has no user message id")?;
    let stored: String = own.db.read(|tx| {
        tx.query_row(
            "SELECT payload_json FROM orchestration_v2_projection_messages WHERE message_id = ?1",
            [id],
            |row| row.get(0),
        )
    })?;
    Ok(serde_json::from_str(&stored)?)
}

async fn reject(socket: &mut Socket, command: &Value) -> TestResult<Value> {
    let answer = call(socket, 3, "orchestration.dispatchCommand", command).await?;
    assert_eq!(answer["_tag"], "Failure", "{answer}");
    Ok(answer)
}

async fn queued(
    own: &Own,
    socket: &mut Socket,
    base: &std::path::Path,
) -> TestResult<(
    tokio::sync::mpsc::UnboundedReceiver<fake_provider::Turn>,
    fake_provider::Turn,
    fake_provider::Turn,
    Value,
)> {
    let mut turns = fake_provider::controlled(own);
    project(socket, base, "p-main", "Delegation").await?;
    dispatch(socket, thread("parent", "p-main", "Parent")).await?;
    dispatch(socket, replay::message("parent", 1)).await?;
    let parent = turn(&mut turns, "parent").await?;
    let original = wait_run(own, "parent", 1, "running").await?;
    let child = delegate(own, &original, "child").await?;
    let first = turn(&mut turns, &child).await?;
    wait_run(own, &child, 1, "running").await?;

    let id = delegate(own, &original, "sibling").await?;
    let other = turn(&mut turns, &id).await?;
    wait_run(own, &id, 1, "running").await?;

    parent.finish("completed").await?;
    wait_run(own, "parent", 1, "completed").await?;
    dispatch(socket, replay::message("parent", 2)).await?;
    let busy = turn(&mut turns, "parent").await?;
    wait_run(own, "parent", 2, "running").await?;
    first.finish("completed").await?;
    let wake = wait_run(own, "parent", 3, "queued").await?;
    assert_eq!(
        task(own, "child")?["completionDelivery"]["state"],
        "claimed"
    );
    Ok((turns, busy, other, wake))
}

#[tokio::test(flavor = "multi_thread")]
async fn cancellation_keeps_the_result_and_the_next_siblings_wake() -> TestResult {
    let base = tempfile::tempdir().unwrap();
    let (own, address) = start_own_with(base.path(), scratch_tools(base.path())).await?;
    let mut socket = open(&address).await?;
    let (mut turns, busy, sibling, wake) = queued(&own, &mut socket, base.path()).await?;
    let mut ordinary = replay::message("parent", 3);
    ordinary["dispatchMode"] = json!({"type": "queue_after_active"});
    ordinary.as_object_mut().unwrap().remove("deliveryIntent");
    dispatch(&mut socket, ordinary).await?;
    let user = wait_run(&own, "parent", 4, "queued").await?;
    dispatch(&mut socket, cancel("ordinary", &user)).await?;
    wait_run(&own, "parent", 4, "cancelled").await?;
    assert_eq!(
        task(&own, "child")?["completionDelivery"]["state"],
        "claimed"
    );
    let result = task(&own, "child")?["result"].clone();
    assert!(!result.is_null());
    let command = cancel("dismiss", &wake);
    dispatch(&mut socket, command.clone()).await?;
    dispatch(&mut socket, command).await?;
    wait_run(&own, "parent", 3, "cancelled").await?;
    let done = task(&own, "child")?;
    assert_eq!(done["status"], "completed");
    assert_eq!(done["result"], result);
    assert_eq!(done["completionDelivery"]["state"], "disposed");
    let origin = wait_run(&own, "parent", 1, "completed").await?;
    let cohort = &origin["delegatedCompletion"];
    assert_eq!(cohort["disposition"], "open");
    assert!(cohort["delivery"].is_null());
    assert_eq!(task(&own, "sibling")?["status"], "running");
    sibling.finish("completed").await?;
    let next = wait_run(&own, "parent", 5, "queued").await?;
    let delivery = &message(&own, &next)?["delegatedCompletion"];
    assert_eq!(delivery["generation"], cohort["nextGeneration"]);
    assert_eq!(
        delivery["taskIds"],
        json!([ids::delegated_task_node("sibling")])
    );
    reject(&mut socket, &cancel("late", &wake)).await?;
    assert_eq!(task(&own, "child")?, done);
    busy.finish("completed").await?;
    let successor = turn(&mut turns, "parent").await?;
    assert_eq!(
        wait_run(&own, "parent", 5, "running").await?["id"],
        next["id"]
    );
    successor.finish("completed").await?;
    wait_run(&own, "parent", 5, "completed").await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn stale_or_guest_wakes_are_refused_and_a_failed_write_rolls_back() -> TestResult {
    let base = tempfile::tempdir().unwrap();
    let (own, address) = start_own_with(base.path(), scratch_tools(base.path())).await?;
    let mut socket = open(&address).await?;
    let (_turns, _busy, _sibling, wake) = queued(&own, &mut socket, base.path()).await?;
    let before = task(&own, "child")?;
    let original = message(&own, &wake)?;
    let parent = wait_run(&own, "parent", 1, "completed").await?;
    let set = |value: &Value| {
        own.db
            .write(|tx| {
                tx.execute(
                    "UPDATE orchestration_v2_projection_messages SET payload_json=?1 WHERE message_id=?2",
                    rusqlite::params![value.to_string(),original["id"].as_str().unwrap()],
                )
            })
            .unwrap();
    };
    for (key, replacement) in [
        ("generation", json!(99)),
        ("parentRunId", wake["id"].clone()),
        ("taskIds", json!(["unrelated"])),
    ] {
        let mut stale = original.clone();
        stale["delegatedCompletion"][key] = replacement;
        set(&stale);
        let answer = reject(&mut socket, &cancel(key, &wake)).await?;
        assert!(answer.to_string().contains("no longer matches"), "{answer}");
    }
    for key in ["id", "runId", "threadId"] {
        let mut stale = original.clone();
        stale[key] = json!("unrelated");
        set(&stale);
        reject(&mut socket, &cancel(key, &wake)).await?;
    }
    let mut guest = original.clone();
    guest["context"] = json!({"guest":{}});
    set(&guest);
    assert!(
        reject(&mut socket, &cancel("denied", &wake))
            .await?
            .to_string()
            .contains("guest links")
    );
    set(&original);

    // Fail after writing the task and parent, before the queued run can be cancelled.
    own.db
        .write(|tx| {
            tx.execute_batch(
                "CREATE TRIGGER fail_cancel BEFORE INSERT ON orchestration_events
                 WHEN NEW.event_type='run.updated'
                   AND json_extract(NEW.payload_json,'$.status')='cancelled'
                 BEGIN SELECT RAISE(ABORT,'synthetic cancellation failure'); END;",
            )
        })
        .unwrap();
    let command = cancel("retry", &wake);
    reject(&mut socket, &command).await?;
    assert_eq!(task(&own, "child")?, before);
    assert_eq!(wait_run(&own, "parent", 1, "completed").await?, parent);
    assert_eq!(wait_run(&own, "parent", 3, "queued").await?, wake);
    own.db
        .write(|tx| tx.execute_batch("DROP TRIGGER fail_cancel"))
        .unwrap();
    dispatch(&mut socket, command).await?;
    assert_eq!(
        task(&own, "child")?["completionDelivery"]["state"],
        "disposed"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restart_does_not_offer_either_dismissed_result_again() -> TestResult {
    let base = tempfile::tempdir().unwrap();
    let (own, address) = start_own_with(base.path(), scratch_tools(base.path())).await?;
    let mut socket = open(&address).await?;
    let (_turns, busy, sibling, wake) = queued(&own, &mut socket, base.path()).await?;
    join_wake(&own, sibling).await?;
    dispatch(&mut socket, cancel("both", &wake)).await?;
    busy.finish("completed").await?;
    wait_run(&own, "parent", 2, "completed").await?;
    let saved = [task(&own, "child")?, task(&own, "sibling")?];
    for result in &saved {
        assert_eq!(result["completionDelivery"]["state"], "disposed");
        assert_eq!(result["status"], "completed");
    }

    // Reopen a consistent copy without reading task_status, which itself acknowledges results.
    let restored = tempfile::tempdir().unwrap();
    let data = restored.path().join("userdata");
    std::fs::create_dir(&data).unwrap();
    let path = data.join(own.db.path().file_name().unwrap());
    rusqlite::Connection::open_with_flags(
        own.db.path(),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap()
    .execute("VACUUM INTO ?1", [path.to_str().unwrap()])
    .unwrap();
    let (again, address) = start_own_with(restored.path(), scratch_tools(restored.path())).await?;
    let mut turns = fake_provider::controlled(&again);
    again
        .recover(tern_server::own::turns::recovery::Trigger::Startup)
        .await;
    again.follow_delegations();

    // A fresh delegation exercises the follower after startup. Only its wake may run.
    let mut socket = open(&address).await?;
    dispatch(&mut socket, replay::message("parent", 4)).await?;
    let parent = turn(&mut turns, "parent").await?;
    let run = wait_run(&again, "parent", 4, "running").await?;
    let id = delegate(&again, &run, "fresh").await?;
    let child = turn(&mut turns, &id).await?;
    wait_run(&again, &id, 1, "running").await?;
    parent.finish("completed").await?;
    wait_run(&again, "parent", 4, "completed").await?;
    child.finish("completed").await?;
    let fresh = turn(&mut turns, "parent").await?;
    let next = wait_run(&again, "parent", 5, "running").await?;
    assert_eq!(
        message(&again, &next)?["delegatedCompletion"]["taskIds"],
        json!([ids::delegated_task_node("fresh")])
    );
    assert_eq!([task(&again, "child")?, task(&again, "sibling")?], saved);
    assert_eq!(
        wait_run(&again, "parent", 3, "cancelled").await?["id"],
        wake["id"]
    );
    let (token, _) = again
        .turns
        .mcp
        .issue("parent", fake_provider::INSTANCE, false, false, false);
    let mut client = McpClient::new(port(&address)?, &token);
    client.open().await?;
    let response = client
        .invoke(
            "task_status",
            json!({"taskId":ids::delegated_task_node("child")}),
            &[],
        )
        .await?;
    assert_eq!(success(&response)["workState"], "result_available");
    assert_eq!(task(&again, "child")?, saved[0]);
    fresh.finish("completed").await?;
    wait_run(&again, "parent", 5, "completed").await?;
    Ok(())
}

async fn join_wake(own: &Own, sibling: fake_provider::Turn) -> TestResult {
    // A second result that arrives before the command joins the queued wake.
    let mut changes = own.db.changes();
    sibling.finish("completed").await?;
    tokio::time::timeout(Duration::from_secs(10), async {
        while task(own, "sibling")?["completionDelivery"]["state"] != "claimed" {
            changes.changed().await?;
        }
        Ok::<_, Box<dyn std::error::Error>>(())
    })
    .await
    .map_err(|_| "sibling completion was not claimed")??;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn task_cancel_removes_only_its_result_from_a_shared_queued_wake() -> TestResult {
    let base = tempfile::tempdir()?;
    let (own, address) = start_own_with(base.path(), scratch_tools(base.path())).await?;
    let mut socket = open(&address).await?;
    let (mut turns, busy, sibling, wake) = queued(&own, &mut socket, base.path()).await?;
    join_wake(&own, sibling).await?;
    let prepared = own.turns.mcp.session("parent").unwrap();
    let token = prepared
        .authorization_header
        .strip_prefix("Bearer ")
        .unwrap();
    let mut agent = McpClient::new(port(&address)?, token);
    agent.open().await?;
    let child = task(&own, "child")?;
    let other = task(&own, "sibling")?;
    let input = json!({"taskId":child["id"], "clientRequestId":"dismiss-child"});
    for _ in 0..2 {
        let reply = agent.invoke("task_cancel", input.clone(), &[]).await?;
        assert_eq!(success(&reply)["status"], "completed");
        let cancelled = task(&own, "child")?;
        assert_eq!(cancelled["result"], child["result"]);
        assert_eq!(cancelled["completionDelivery"]["state"], "disposed");
        assert_eq!(task(&own, "sibling")?, other);
        let updated = message(&own, &wake)?;
        assert_eq!(
            updated["delegatedCompletion"]["taskIds"],
            json!([other["id"]])
        );
        assert!(
            !updated["text"]
                .as_str()
                .unwrap()
                .contains(child["id"].as_str().unwrap())
        );
    }
    busy.finish("completed").await?;
    let delivered = turn(&mut turns, "parent").await?;
    wait_run(&own, "parent", 3, "running").await?;
    delivered.finish("completed").await?;
    wait_run(&own, "parent", 3, "completed").await?;
    Ok(())
}
