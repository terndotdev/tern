//! Messages a usage limit left in the queue (#1275): they follow the thread to the account it
//! moves to, and an idle thread settles without the automatic ones.

use std::time::Duration;

use super::delegated_wait::turn;
use super::interrupt::wait_run;
use super::queue_order::{TARGET, background_wake, queue_message, record, watch_wake};
use super::*;

/// The run that sends `message`, once it is `status`. Its ordinal moves when another run starts
/// ahead of it, so it is found by its message.
async fn run_of(own: &Own, message: &str, status: &str) -> TestResult<Value> {
    let read = || {
        record(
            own,
            "SELECT payload_json FROM orchestration_v2_projection_runs \
             WHERE json_extract(payload_json, '$.userMessageId') = ?1",
            message,
        )
    };
    let waited = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let run = read()?;
            if run["status"] == status {
                return Ok(run);
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    match waited {
        Ok(run) => run,
        Err(_) => Err(format!("{message} did not become {status}: {}", read()?).into()),
    }
}

fn queued_runs(own: &Own) -> TestResult<i64> {
    Ok(own.db.read(|tx| {
        tx.query_row(
            "SELECT count(*) FROM orchestration_v2_projection_runs \
             WHERE thread_id = ?1 AND status = 'queued'",
            [TARGET],
            |row| row.get(0),
        )
    })?)
}

/// `TARGET` stopped on its account's usage limit, with its queue held: the wakes of a pull request
/// and of a background command, the `report` of the agent of `sender`, and a message of the
/// user's, `m-target-1`.
struct Limited {
    socket: Socket,
    turns: tokio::sync::mpsc::UnboundedReceiver<fake_provider::Turn>,
    agent: McpClient,
    report: String,
    _sender: fake_provider::Turn,
}

async fn limited(own: &Own, address: &str, base: &std::path::Path) -> TestResult<Limited> {
    let mut turns = fake_provider::controlled(own);
    let mut socket = open(address).await?;
    project(&mut socket, base, "p-main", "Stale queue").await?;
    for id in ["sender", TARGET] {
        dispatch(&mut socket, thread(id, "p-main", id)).await?;
    }
    dispatch(&mut socket, replay::message("sender", 0)).await?;
    let sender = turn(&mut turns, "sender").await?;
    wait_run(own, "sender", 1, "running").await?;
    let (token, _) = own
        .turns
        .mcp
        .issue("sender", fake_provider::INSTANCE, false, false, false);
    let mut agent = McpClient::new(port(address)?, &token);
    agent.open().await?;

    dispatch(&mut socket, replay::message(TARGET, 0)).await?;
    let running = turn(&mut turns, TARGET).await?;
    wait_run(own, TARGET, 1, "running").await?;
    watch_wake(own, 12).await?;
    wait_run(own, TARGET, 2, "queued").await?;
    background_wake(own, TARGET);
    wait_run(own, TARGET, 3, "queued").await?;
    let sent = agent
        .invoke(
            "tern_thread_send",
            json!({"threadId": TARGET, "message": "The release is ready.", "mode": "queue"}),
            &[],
        )
        .await?;
    success(&sent);
    let report = wait_run(own, TARGET, 4, "queued").await?["userMessageId"]
        .as_str()
        .ok_or("the report has no message")?
        .to_owned();
    dispatch(&mut socket, queue_message(1)?).await?;
    wait_run(own, TARGET, 5, "queued").await?;
    running
        .fail(json!({
            "class": "usage_limit", "message": "The fake plan is out of requests.",
            "code": "rate_limit", "retryable": true, "resetAt": "2099-01-01T00:00:00.000Z",
        }))
        .await?;
    wait_run(own, TARGET, 1, "failed").await?;
    Ok(Limited {
        socket,
        turns,
        agent,
        report,
        _sender: sender,
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn a_held_queue_follows_the_thread_to_the_account_it_moves_to() -> TestResult {
    let base = tempfile::tempdir()?;
    let (own, address) = start_own_with(base.path(), scratch_tools(base.path())).await?;
    let Limited {
        mut socket,
        mut turns,
        report,
        ..
    } = limited(&own, &address, base.path()).await?;

    // The user goes on from another account.
    let account = own
        .settings
        .create_codex_shadow("Work", &uuid::Uuid::new_v4().to_string())
        .await
        .map_err(|error| error.to_string())?;
    let selection = json!({"instanceId": account, "model": "gpt-5.4"});
    dispatch(
        &mut socket,
        json!({
            "type": "thread.model-selection.set", "commandId": "switch", "threadId": TARGET,
            "modelSelection": selection,
        }),
    )
    .await?;
    dispatch(&mut socket, replay::message(TARGET, 2)).await?;
    let went_on = turn(&mut turns, TARGET).await?;
    let conversation = run_of(&own, "m-target-2", "running").await?["providerThreadId"].clone();
    went_on.finish("completed").await?;

    for message in ["watch-wake-12", &report, "m-target-1"] {
        let delivered = turn(&mut turns, TARGET).await?;
        let run = run_of(&own, message, "running").await?;
        assert_eq!(run["providerInstanceId"], json!(account), "{run}");
        assert_eq!(run["modelSelection"], selection, "{run}");
        assert_eq!(run["providerThreadId"], conversation, "{run}");
        assert_eq!(delivered.input["runId"], run["id"]);
        delivered.finish("completed").await?;
        run_of(&own, message, "completed").await?;
    }
    // The session that would show the background command's output is gone.
    run_of(&own, "background-wake", "cancelled").await?;
    assert_eq!(queued_runs(&own)?, 0);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn an_idle_thread_settles_without_the_automatic_messages_it_held() -> TestResult {
    let base = tempfile::tempdir()?;
    let (own, address) = start_own_with(base.path(), scratch_tools(base.path())).await?;
    let Limited {
        mut socket,
        mut agent,
        report,
        ..
    } = limited(&own, &address, base.path()).await?;
    let settle = json!({"threadId": TARGET, "action": "settle"});

    // A person's message still has to be sent or removed first.
    let draft = run_of(&own, "m-target-1", "queued").await?;
    let refused = refusal(
        &agent
            .invoke("tern_thread_organize", settle.clone(), &[])
            .await?,
    )?;
    assert!(
        refused.to_string().contains("has a queued message"),
        "{refused}"
    );
    run_of(&own, "watch-wake-12", "queued").await?;
    dispatch(
        &mut socket,
        json!({
            "type": "queued-run.cancel", "commandId": "remove", "threadId": TARGET,
            "runId": draft["id"],
        }),
    )
    .await?;

    success(&agent.invoke("tern_thread_organize", settle, &[]).await?);
    for message in ["watch-wake-12", "background-wake", &report] {
        let run = run_of(&own, message, "cancelled").await?;
        assert!(run["completedAt"].is_string(), "{run}");
    }
    assert_eq!(queued_runs(&own)?, 0);
    let settled = record(
        &own,
        "SELECT payload_json FROM orchestration_v2_projection_threads WHERE thread_id = ?1",
        TARGET,
    )?;
    assert_eq!(settled["settledOverride"], "settled", "{settled}");
    Ok(())
}
