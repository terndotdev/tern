//! Deliver a steer and commit its fallback, if any, with the effect outcome.

use jiff::Timestamp;
use rusqlite::{OptionalExtension, params};

use super::{Claimed, WORKER, fail, succeed};
use crate::db::Database;
use crate::threads::{control, launch, read_receipt};
use crate::turns::{SteerFailed, intake};

/// Reuse the stored message, including its sender and completion cohort.
fn steer_follow_up(
    message: &serde_json::Map<String, serde_json::Value>,
    declined: bool,
) -> crate::turns::intake::Message {
    let text = |key: &str| {
        message
            .get(key)
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned)
    };
    let notification = message
        .get("notification")
        .filter(|value| !value.is_null())
        .cloned();
    let completion = message
        .get("delegatedCompletion")
        .filter(|v| v.is_object())
        .cloned();
    crate::turns::intake::Message {
        message_id: text("id").unwrap_or_default(),
        text: text("text").unwrap_or_default(),
        attachments: message
            .get("attachments")
            .and_then(serde_json::Value::as_array)
            .cloned()
            .unwrap_or_default(),
        created_by: text("createdBy").unwrap_or_default(),
        creation_source: text("creationSource").unwrap_or_default(),
        prepare: None,
        title_seed: None,
        queue: declined || notification.is_some() || completion.is_some(),
        delivery_intent: None,
        notification,
        delegated_completion: completion,
        restart_continuation_of: None,
        manual_continuation_of: None,
        usage_limit_continuation_of: None,
        usage_limit_recovery_request_id: None,
        switch: None,
        fork: None,
        import: None,
        fresh_context: false,
        scheduled_task_id: text("scheduledTaskId"),
        explicit_queue: false,
        steer: None,
        sender_thread_id: text("senderThreadId"),
        explicit_steer: None,
        context: message.get("context").cloned(),
        limit: None,
    }
}

/// The adapter call runs outside the writer. A retry and its effect finish
/// together, so replay can neither steer twice nor create a second run.
pub(super) fn deliver_steer(
    db: &Database,
    thread: &str,
    effect: &Claimed,
    providers: &dyn intake::Providers,
    send: impl FnOnce() -> Result<(), SteerFailed>,
) -> rusqlite::Result<bool> {
    let command = format!("command:steer-follow-up:{}", effect.id);
    if let Some(receipt) = db.read(|tx| read_receipt(tx, &command))? {
        db.write(|tx| {
            if receipt.thread_id == thread
                && receipt.command_type == "message.dispatch"
                && receipt.status == "accepted"
            {
                succeed(tx, &effect.id)
            } else {
                fail(tx, &effect.id, "The steering follow-up was not accepted.")
            }
        })?;
        return Ok(false);
    }
    let declined = match send() {
        Ok(()) => {
            db.write(|tx| succeed(tx, &effect.id))?;
            return Ok(false);
        }
        Err(SteerFailed::Other(error)) => {
            db.write(|tx| fail(tx, &effect.id, &error))?;
            return Ok(false);
        }
        Err(SteerFailed::Declined) => true,
        Err(SteerFailed::TurnCompleted) => false,
    };
    let written = db.write(|tx| store_retry(tx, thread, effect, providers, &command, declined));

    match written {
        Ok(queued) => Ok(queued),
        Err(error) => {
            db.write(|tx| fail(tx, &effect.id, "Could not store the steering follow-up."))?;
            Err(error)
        }
    }
}

fn store_retry(
    tx: &rusqlite::Transaction<'_>,
    thread: &str,
    effect: &Claimed,
    providers: &dyn intake::Providers,
    command: &str,
    declined: bool,
) -> rusqlite::Result<bool> {
    if !tx
        .prepare_cached(
            "SELECT 1 FROM orchestration_v2_effect_outbox
            WHERE effect_id=?1 AND status='running' AND lease_owner=?2",
        )?
        .exists([effect.id.as_str(), WORKER])?
    {
        return Ok(false);
    }
    let request = &effect.request;
    let id = request["messageId"].as_str().unwrap_or_default();
    let Some(stored) = control::message(tx, thread, id)? else {
        fail(tx, &effect.id, "Missing steering message.")?;
        return Ok(false);
    };
    let Some(source) = stored.get("runId").and_then(serde_json::Value::as_str) else {
        fail(tx, &effect.id, "Missing steering run.")?;
        return Ok(false);
    };
    let selection_json: Option<Option<String>> = tx.prepare_cached(
            "SELECT json_extract(r.payload_json,'$.modelSelection') FROM orchestration_v2_projection_provider_turns t
             JOIN orchestration_v2_projection_run_attempts a ON a.attempt_id=t.run_attempt_id
             JOIN orchestration_v2_projection_runs r ON r.run_id=a.run_id AND r.thread_id=t.thread_id
             WHERE t.thread_id=?1 AND t.provider_turn_id=?2 AND a.run_id=?3"
        )?.query_row(params![thread,request["providerTurnId"].as_str(),source],|row|row.get(0)).optional()?;
    let Some(selection_json) = selection_json else {
        fail(
            tx,
            &effect.id,
            "The steering message no longer belongs to this turn.",
        )?;
        return Ok(false);
    };
    let run_selection = selection_json.and_then(|v| serde_json::from_str(&v).ok());
    let message = steer_follow_up(&stored, declined);
    let selection = request
        .get("modelSelection")
        .filter(|_| declined)
        .or_else(|| {
            run_selection
                .as_ref()
                .filter(|_| message.delegated_completion.is_some())
        });
    let retry = intake::Retry {
        source,
        declined,
        after: request["steerFollowUpAfterRunOrdinal"].as_i64(),
        selection,
    };
    let plan = intake::decide_message(
        tx,
        thread,
        command,
        &message,
        providers,
        Timestamp::now().as_millisecond(),
        Some(retry),
    )?;
    let queued = plan.as_ref().is_ok_and(|p| {
        p.events
            .iter()
            .any(|e| e.kind == "run.created" && e.payload["status"] == "queued")
    });
    match launch::commit_internal(tx, command, thread, "message.dispatch", plan)? {
        Ok(_) => {
            succeed(tx, &effect.id)?;
            Ok(queued)
        }
        Err(error) => {
            fail(tx, &effect.id, &error)?;
            Ok(false)
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::steer_follow_up;
    use crate::turns::intake::{
        self,
        tests::{COORDINATOR, Claude, coordinator, steers},
    };

    #[test]
    fn a_declined_steer_keeps_its_place_without_releasing_held_messages() {
        let thread = coordinator(steers(), "running", "running");
        thread.queued(2, None, true);
        thread.queued(3, None, true);
        let stored = json!({"id":"steer","runId":"r1","text":"Check this","createdBy":"user","creationSource":"web"});
        let message = steer_follow_up(stored.as_object().unwrap(), true);
        let plan = thread
            .db
            .read(|tx| {
                intake::decide_message(
                    tx,
                    COORDINATOR,
                    "retry",
                    &message,
                    &Claude,
                    0,
                    Some(intake::Retry {
                        source: "r1",
                        declined: true,
                        after: Some(2),
                        selection: None,
                    }),
                )
            })
            .unwrap()
            .unwrap();
        let created = &plan
            .events
            .iter()
            .find(|e| e.kind == "run.created")
            .unwrap()
            .payload;
        assert_eq!(created["queuePosition"], 3);
        assert_eq!(created["queueHeld"], true);
        assert!(plan.events.iter().any(|e| e.kind == "run.updated"
            && e.payload["id"] == "r3"
            && e.payload["queuePosition"] == 4
            && e.payload["queueHeld"] == true));
    }

    #[test]
    fn a_steer_that_missed_its_turn_starts_one_and_a_declined_one_queues() {
        let message = json!({
            "id": "m-1",
            "text": "also check the tests",
            "attachments": [],
            "createdBy": "user",
            "creationSource": "web",
            "scheduledTaskId": "task-1",
        });
        let message = message.as_object().unwrap();
        let missed = steer_follow_up(message, false);
        assert_eq!(missed.message_id, "m-1");
        assert_eq!(missed.scheduled_task_id.as_deref(), Some("task-1"));
        assert!(!missed.queue);
        assert!(steer_follow_up(message, true).queue);
        // An automatic message always queues.
        let mut automatic = message.clone();
        automatic.insert("notification".into(), json!({ "kind": "task" }));
        assert!(steer_follow_up(&automatic, false).queue);
        let mut wake = message.clone();
        let delivery = json!({"parentRunId":"parent","deliveryId":"wake"});
        wake.insert("delegatedCompletion".into(), delivery.clone());
        let retry = steer_follow_up(&wake, false);
        assert!(retry.queue);
        assert_eq!(retry.delegated_completion, Some(delivery));
    }

    use super::super::claim;
    use super::{Claimed, SteerFailed, deliver_steer};
    use intake::tests::{Thread, agent_send};

    fn pending(thread: &Thread, id: &str) -> Claimed {
        let plan = thread.plan(&agent_send("auto", "worker", id)).unwrap();
        thread
            .db
            .write(|tx| {
                crate::threads::commit(
                    tx,
                    &format!("command:{id}"),
                    COORDINATOR,
                    "message.dispatch",
                    &plan,
                )?;
                claim(tx, COORDINATOR)
            })
            .unwrap()
            .unwrap()
    }

    fn status(thread: &Thread, effect: &Claimed) -> String {
        thread
            .db
            .read(|tx| {
                tx.query_row(
                    "SELECT status FROM orchestration_v2_effect_outbox WHERE effect_id=?1",
                    [&effect.id],
                    |row| row.get(0),
                )
            })
            .unwrap()
    }

    #[test]
    fn a_steer_replays_once_only_for_completed_or_declined_turns() {
        for (result, retry) in [
            (Ok(()), false),
            (Err(SteerFailed::Other("uncertain".into())), false),
            (Err(SteerFailed::TurnCompleted), true),
            (Err(SteerFailed::Declined), true),
        ] {
            let thread = coordinator(steers(), "running", "running");
            let effect = pending(&thread, "steer");
            let failed = result.is_err() && !retry;
            let queued =
                deliver_steer(&thread.db, COORDINATOR, &effect, &Claude, || result).unwrap();
            assert_eq!(queued, retry);
            assert_eq!(
                status(&thread, &effect),
                if failed { "failed" } else { "succeeded" }
            );
            if retry {
                let db = crate::db::Database::open(thread.db.path().parent().unwrap()).unwrap();
                deliver_steer(&db, COORDINATOR, &effect, &Claude, || {
                    panic!("a replay reached the provider")
                })
                .unwrap();
            }
            thread
                .db
                .read(|tx| {
                    let runs = crate::threads::control::runs(tx, COORDINATOR)?;
                    assert_eq!(runs.len(), if retry { 2 } else { 1 });
                    let message =
                        crate::threads::control::message(tx, COORDINATOR, "steer")?.unwrap();
                    assert_eq!(message["runId"], runs.last().unwrap()["id"]);
                    assert_eq!(message["senderThreadId"], "worker");
                    assert!(crate::threads::read_receipt(tx, "command:steer")?.is_some());
                    assert_eq!(
                        crate::threads::read_receipt(
                            tx,
                            &format!("command:steer-follow-up:{}", effect.id)
                        )?
                        .is_some(),
                        retry
                    );
                    Ok::<_, rusqlite::Error>(())
                })
                .unwrap();
        }
    }

    #[test]
    fn stop_prevents_a_declined_steer_from_starting_again() {
        let thread = coordinator(steers(), "running", "running");
        let effect = pending(&thread, "stopped");
        thread.stopping();
        assert!(
            !deliver_steer(&thread.db, COORDINATOR, &effect, &Claude, || Err(
                SteerFailed::Declined
            ))
            .unwrap()
        );
        assert_eq!(status(&thread, &effect), "succeeded");
        assert_eq!(
            thread
                .db
                .read(|tx| crate::threads::control::runs(tx, COORDINATOR))
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn a_refused_retry_fails_its_effect() {
        let thread = coordinator(steers(), "running", "running");
        let effect = pending(&thread, "missing");
        thread
            .db
            .write(|tx| {
                tx.execute(
                    "DELETE FROM orchestration_v2_projection_messages WHERE message_id='missing'",
                    [],
                )
            })
            .unwrap();
        assert!(
            !deliver_steer(&thread.db, COORDINATOR, &effect, &Claude, || Err(
                SteerFailed::Declined
            ))
            .unwrap()
        );
        assert_eq!(status(&thread, &effect), "failed");
    }

    #[test]
    fn a_completed_turn_starts_the_same_message_immediately() {
        let thread = coordinator(steers(), "running", "running");
        let effect = pending(&thread, "late");
        thread.db.write(|tx| tx.execute_batch("
            UPDATE orchestration_v2_projection_runs SET status='completed', payload_json=json_set(payload_json,'$.status','completed');
            UPDATE orchestration_v2_projection_provider_turns SET status='completed', payload_json=json_set(payload_json,'$.status','completed');
        ")).unwrap();
        assert!(
            !deliver_steer(&thread.db, COORDINATOR, &effect, &Claude, || Err(
                SteerFailed::TurnCompleted
            ))
            .unwrap()
        );
        assert_eq!(status(&thread, &effect), "succeeded");
        let runs = thread
            .db
            .read(|tx| crate::threads::control::runs(tx, COORDINATOR))
            .unwrap();
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[1]["userMessageId"], "late");
        assert_ne!(runs[1]["status"], "queued");
    }

    #[test]
    fn storage_failure_rolls_back_the_retry_and_fails_the_effect() {
        let thread = coordinator(steers(), "running", "running");
        let effect = pending(&thread, "write");
        thread
            .db
            .write(|tx| {
                tx.execute_batch(
                    "
            CREATE TRIGGER reject_retry BEFORE INSERT ON orchestration_v2_projection_runs
            BEGIN SELECT RAISE(ABORT,'synthetic write failure'); END;
        ",
                )
            })
            .unwrap();
        assert!(
            deliver_steer(&thread.db, COORDINATOR, &effect, &Claude, || Err(
                SteerFailed::Declined
            ))
            .is_err()
        );
        assert_eq!(status(&thread, &effect), "failed");
        thread
            .db
            .read(|tx| {
                assert_eq!(crate::threads::control::runs(tx, COORDINATOR)?.len(), 1);
                assert!(
                    crate::threads::read_receipt(
                        tx,
                        &format!("command:steer-follow-up:{}", effect.id)
                    )?
                    .is_none()
                );
                Ok::<_, rusqlite::Error>(())
            })
            .unwrap();
    }

    #[test]
    fn successive_declines_keep_the_original_message_order() {
        let thread = coordinator(steers(), "running", "running");
        let first = pending(&thread, "first");
        let plan = thread
            .plan(&agent_send("auto", "worker", "second"))
            .unwrap();
        thread
            .db
            .write(|tx| {
                crate::threads::commit(tx, "second", COORDINATOR, "message.dispatch", &plan)
            })
            .unwrap();
        let decline = |effect: &Claimed| {
            assert!(
                deliver_steer(&thread.db, COORDINATOR, effect, &Claude, || Err(
                    SteerFailed::Declined
                ))
                .unwrap()
            );
        };
        decline(&first);
        let second = thread
            .db
            .write(|tx| claim(tx, COORDINATOR))
            .unwrap()
            .unwrap();
        decline(&second);
        let runs = thread
            .db
            .read(|tx| crate::threads::control::runs(tx, COORDINATOR))
            .unwrap();
        assert_eq!(runs[1]["userMessageId"], "first");
        assert_eq!(runs[1]["queuePosition"], 1);
        assert_eq!(runs[2]["userMessageId"], "second");
        assert_eq!(runs[2]["queuePosition"], 2);
    }
}
