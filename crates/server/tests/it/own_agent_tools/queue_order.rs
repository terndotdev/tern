//! Messages sent to a thread whose queue holds automatic ones wait behind them, and the queue
//! runs each in its turn (#958).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use super::delegated_wait::turn;
use super::interrupt::wait_run;
use super::*;
use tern_server_provider::event::{ContinuationGuard, Dispatch, OfferGuard};
use tern_server_threads::threads::watches::{WakeDraft, WatchEntry, WatchSync, wake_message};
use tern_server_threads::threads::{Command, Kind};

pub(super) const TARGET: &str = "target";

/// An adapter's callbacks that hold its offer current, and note a run that never started.
#[derive(Default)]
struct Current {
    never_started: Arc<AtomicBool>,
}

impl ContinuationGuard for Current {
    fn clear_if_current(&self) {}
    fn run_ended_without_starting(&self) {
        self.never_started.store(true, Ordering::SeqCst);
    }
    fn dispatch_if_current(
        &self,
        dispatch: Dispatch,
    ) -> futures_util::future::BoxFuture<'static, Option<Result<(), String>>> {
        Box::pin(async move { Some(dispatch.await) })
    }
}

pub(super) fn record(own: &Own, sql: &str, id: &str) -> TestResult<Value> {
    let payload: String = own
        .db
        .read(|tx| tx.query_row(sql, [id], |row| row.get(0)))?;
    Ok(serde_json::from_str(&payload)?)
}

/// Watches a pull request from `TARGET` and queues the wake of its failed checks.
pub(super) async fn watch_wake(own: &Own, number: u64) -> TestResult {
    let watched = own
        .threads
        .dispatch(&json!({
            "type": "thread.pull-request.watch", "commandId": format!("watch-{number}"),
            "threadId": TARGET, "host": "github.com", "repository": "example/fixture",
            "number": number, "watching": true, "until": "merged",
            "link": {
                "url": format!("https://github.com/example/fixture/pull/{number}"),
                "source": "agent",
            },
        }))
        .await;
    assert!(
        matches!(watched, tern_server_wire::Answer::Exit(Ok(_))),
        "{watched:?}"
    );
    let thread = record(
        own,
        "SELECT payload_json FROM orchestration_v2_projection_threads WHERE thread_id = ?1",
        TARGET,
    )?;
    let watch = thread["pullRequests"]
        .as_array()
        .ok_or("fixture thread has no pull requests array")?
        .iter()
        .find(|link| link["number"] == number)
        .ok_or_else(|| format!("fixture pull request {number} is missing"))?["watch"]
        .clone();
    let entries = vec![WatchEntry {
        key: tern_server_vcs::pull_requests::normalize_key("github.com", "example/fixture", number),
        started_at: watch["startedAt"]
            .as_str()
            .ok_or("fixture watch has no start time")?
            .to_owned(),
        watch: Some(watch),
        checks_pending_before: None,
        ended_watch: None,
        includes_remarks: false,
    }];
    let wake = wake_message(
        &entries,
        WakeDraft {
            message_id: format!("watch-wake-{number}"),
            text: "Checks failed".into(),
            notification: json!({"outcome": "failed", "summary": "Checks failed"}),
            sections: None,
        },
    );
    own.threads.dispatch_internal(&Command {
        command_id: format!("watch-sync-{number}"),
        thread_id: TARGET.into(),
        kind: Kind::PullRequestWatchSync(Box::new(WatchSync {
            entries,
            wake: Some(Box::new(wake)),
        })),
    });
    Ok(())
}

/// Queues the wake of a background command that finished after its turn.
pub(super) fn background_wake(own: &Own, target: &str) {
    own.threads.offer_continuation(
        &json!({
            "threadId": target, "providerThreadId": "fixture", "driver": "codex",
            "messageId": "background-wake", "detail": "The build finished.",
            "notification": {
                "source": {"kind": "command"}, "outcome": "completed",
                "summary": "The build finished",
            },
        }),
        OfferGuard(Arc::new(Current::default())),
    );
}

pub(super) fn queue_message(number: usize) -> TestResult<Value> {
    let mut message = replay::message(TARGET, number);
    message["dispatchMode"] = json!({"type": "queue_after_active"});
    message
        .as_object_mut()
        .ok_or("queued message fixture must be an object")?
        .remove("deliveryIntent");
    Ok(message)
}

#[tokio::test(flavor = "multi_thread")]
async fn messages_behind_automatic_ones_run_in_the_order_they_were_sent() -> TestResult {
    let base = tempfile::tempdir().unwrap();
    let (own, address) = start_own_with(base.path(), scratch_tools(base.path())).await?;
    let mut turns = fake_provider::controlled(&own);
    let mut socket = open(&address).await?;
    project(&mut socket, base.path(), "p-main", "Queue order").await?;
    for id in ["sender", TARGET] {
        dispatch(&mut socket, thread(id, "p-main", id)).await?;
    }
    dispatch(&mut socket, replay::message("sender", 0)).await?;
    let _sender = turn(&mut turns, "sender").await?;
    wait_run(&own, "sender", 1, "running").await?;
    dispatch(&mut socket, replay::message(TARGET, 0)).await?;
    let mut running = turn(&mut turns, TARGET).await?;
    wait_run(&own, TARGET, 1, "running").await?;

    watch_wake(&own, 12).await?;
    wait_run(&own, TARGET, 2, "queued").await?;
    dispatch(&mut socket, queue_message(1)?).await?;
    wait_run(&own, TARGET, 3, "queued").await?;
    background_wake(&own, TARGET);
    wait_run(&own, TARGET, 4, "queued").await?;
    let mut scheduled = queue_message(2)?;
    scheduled["scheduledTaskId"] = json!("nightly");
    dispatch(&mut socket, scheduled).await?;
    wait_run(&own, TARGET, 5, "queued").await?;
    let (token, _) = own
        .turns
        .mcp
        .issue("sender", fake_provider::INSTANCE, false, false, false);
    let mut agent = McpClient::new(port(&address)?, &token);
    agent.open().await?;
    let sent = agent
        .invoke(
            "tern_thread_send",
            json!({"threadId": TARGET, "message": "The release is ready.", "mode": "queue"}),
            &[],
        )
        .await?;
    success(&sent);
    wait_run(&own, TARGET, 6, "queued").await?;

    // A wake stored with its notice starts in its turn too.
    own.db
        .write(|tx| {
            tx.execute(
                "UPDATE orchestration_v2_projection_messages SET payload_json = \
                 json_set(payload_json, '$.notification', json(?1)) \
                 WHERE message_id = 'background-wake'",
                [json!({
                    "source": {"kind": "background_command"}, "outcome": "completed",
                    "summary": "The build finished",
                })
                .to_string()],
            )
        })
        .unwrap();

    for ordinal in 2..=6 {
        running.finish("completed").await?;
        running = turn(&mut turns, TARGET).await?;
        let run = wait_run(&own, TARGET, ordinal, "running").await?;
        let message = record(
            &own,
            "SELECT payload_json FROM orchestration_v2_projection_messages WHERE message_id = ?1",
            run["userMessageId"].as_str().unwrap(),
        )?;
        let id = message["id"].as_str().unwrap();
        match ordinal {
            2 => assert_eq!(id, "watch-wake-12"),
            3 => assert_eq!(id, "m-target-1"),
            4 => assert_eq!(id, "background-wake"),
            5 => assert_eq!(id, "m-target-2"),
            _ => assert_eq!(message["text"], "The release is ready."),
        }
        for later in ordinal + 1..=6 {
            wait_run(&own, TARGET, later, "queued").await?;
        }
    }
    running.finish("completed").await?;
    wait_run(&own, TARGET, 6, "completed").await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_message_after_stop_runs_though_a_watch_wake_was_held() -> TestResult {
    let base = tempfile::tempdir().unwrap();
    let (own, address) = start_own_with(base.path(), scratch_tools(base.path())).await?;
    let mut turns = fake_provider::controlled(&own);
    let mut socket = open(&address).await?;
    project(&mut socket, base.path(), "p-main", "Stopped queue").await?;
    dispatch(&mut socket, thread(TARGET, "p-main", TARGET)).await?;
    dispatch(&mut socket, replay::message(TARGET, 0)).await?;
    let _stopped = turn(&mut turns, TARGET).await?;
    wait_run(&own, TARGET, 1, "running").await?;
    watch_wake(&own, 12).await?;
    wait_run(&own, TARGET, 2, "queued").await?;
    let stop = json!({"type": "thread.stop", "commandId": "stop", "threadId": TARGET});
    dispatch(&mut socket, stop).await?;
    wait_run(&own, TARGET, 1, "interrupted").await?;
    assert_eq!(
        wait_run(&own, TARGET, 2, "queued").await?["queueHeld"],
        true
    );

    dispatch(&mut socket, replay::message(TARGET, 1)).await?;
    let sent = turn(&mut turns, TARGET).await?;
    let run = wait_run(&own, TARGET, 3, "running").await?;
    assert_eq!(run["userMessageId"], "m-target-1");
    // Stop ended the watch, so the queue drops its wake instead of running it.
    sent.finish("completed").await?;
    wait_run(&own, TARGET, 2, "cancelled").await?;
    Ok(())
}

/// The adapter then stops listing the work the wake would have reported, and can offer again.
#[tokio::test(flavor = "multi_thread")]
async fn a_wake_cancelled_in_the_queue_is_released_and_one_that_ran_is_not() -> TestResult {
    let base = tempfile::tempdir().unwrap();
    let (own, address) = start_own_with(base.path(), scratch_tools(base.path())).await?;
    let mut turns = fake_provider::controlled(&own);
    let mut socket = open(&address).await?;
    project(&mut socket, base.path(), "p-main", "Cancelled wake").await?;
    for (target, cancelled) in [("cancelled", true), ("ran", false)] {
        dispatch(&mut socket, thread(target, "p-main", target)).await?;
        dispatch(&mut socket, replay::message(target, 0)).await?;
        let running = turn(&mut turns, target).await?;
        let guard = Current::default();
        let never_started = guard.never_started.clone();
        own.threads.offer_continuation(
            &json!({
                "threadId": target, "providerThreadId": "fixture", "driver": "codex",
                "messageId": format!("wake-{target}"), "detail": "The build finished.",
            }),
            OfferGuard(Arc::new(guard)),
        );
        let wake = wait_run(&own, target, 2, "queued").await?;
        assert!(!never_started.load(Ordering::SeqCst));
        if cancelled {
            let cancel = json!({
                "type": "queued-run.cancel", "commandId": "cancel-wake",
                "threadId": target, "runId": wake["id"],
            });
            dispatch(&mut socket, cancel).await?;
            tokio::time::timeout(std::time::Duration::from_secs(5), async {
                while !never_started.load(Ordering::SeqCst) {
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                }
            })
            .await?;
            running.finish("completed").await?;
        } else {
            running.finish("completed").await?;
            turn(&mut turns, target).await?.finish("completed").await?;
            wait_run(&own, target, 2, "completed").await?;
            assert!(!never_started.load(Ordering::SeqCst));
        }
    }
    Ok(())
}
