use super::interrupt::wait_run;
use super::*;
use fake_provider::Turn;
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
    let (token, _) = own
        .turns
        .mcp
        .issue("parent", fake_provider::INSTANCE, false, false, false);
    let mut agent = McpClient::new(port(&address)?, &token);
    agent.open().await?;
    parent.finish("completed").await?;
    wait_run(&own, "parent", 1, "completed").await?;
    let mut input =
        json!({"threadId": "parent", "untilDelegatedWorkSettled": true, "timeoutMs": 5});
    let pending = agent.invoke(WAIT, input.clone(), &[]).await?;
    assert_eq!(success(&pending)["timedOut"], true);

    let task = tern_server_provider::ids::delegated_task_node("cancel-me");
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
    // The task can settle before the interrupt worker observes its terminal event.
    // Let that worker finish before tearing down the runtime.
    let mut changes = own.db.changes();
    tokio::time::timeout(Duration::from_secs(10), async {
        while own
            .db
            .read(|tx| {
                tx.prepare_cached(
                    "SELECT 1 FROM orchestration_v2_effect_outbox WHERE thread_id = ?1 \
                 AND effect_type = 'provider-turn.interrupt' AND status IN ('pending', 'running')",
                )?
                .exists([&child])
            })
            .unwrap()
        {
            changes.changed().await.unwrap();
        }
    })
    .await
    .expect("child interrupt finished");
    Ok(())
}
