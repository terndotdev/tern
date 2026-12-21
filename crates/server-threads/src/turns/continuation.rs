//! The `provider-runtime.continue` effect a restart's recovery queues
//! (`RestartContinuation.continueRestartedRun`): once the checks pass, the thread gets an
//! automatic message that asks the agent to continue the turn the restart cut short, shown as a
//! notice in place of a user's message.
//!
//! What the checks decide, what the message says and when a continuation that failed to start
//! starts again are `tern-server-threads-model`'s `turns::continuation`; this module reads the
//! records in upstream's order, sends the message and queues the retry.

use rusqlite::{OptionalExtension, Transaction};
use serde_json::{Map, Value};
use tern_server_threads_model::turns::continuation::{
    self as model, Held, Source, delivered_attempts, previous_effect, retry_command_id,
    retry_effect, start_retry_delay,
};

use super::intake::Message;
use crate::threads::control;

type Record = Map<String, Value>;

fn text<'a>(record: &'a Record, key: &str) -> Option<&'a str> {
    record.get(key).and_then(Value::as_str)
}

fn records(
    transaction: &Transaction<'_>,
    table: &str,
    thread_id: &str,
) -> rusqlite::Result<Vec<Record>> {
    Ok(transaction
        .prepare_cached(&format!(
            "SELECT payload_json FROM {table} WHERE thread_id = ?1"
        ))?
        .query_map([thread_id], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .filter_map(|text| serde_json::from_str(&text).ok())
        .collect())
}

/// `continueRestartedRun`: the message that continues `source_run_id`, or `None` when the run
/// is not to be continued. `continues` is the thread's project's
/// `continueThreadsAfterServerUpdate`.
pub fn message(
    transaction: &Transaction<'_>,
    thread_id: &str,
    source_run_id: &str,
    process_loss_count: Option<i64>,
    continues: &dyn Fn(&str) -> bool,
    now: i64,
) -> rusqlite::Result<Option<Message>> {
    let thread: Option<String> = transaction
        .prepare_cached(
            "SELECT payload_json FROM orchestration_v2_projection_threads WHERE thread_id = ?1",
        )?
        .query_row([thread_id], |row| row.get(0))
        .optional()?;
    let Some(thread) = thread.and_then(|text| serde_json::from_str::<Record>(&text).ok()) else {
        return Ok(None);
    };
    if !continues(text(&thread, "projectId").unwrap_or_default()) {
        return Ok(None);
    }
    let message_id = model::message_id(source_run_id);
    if control::message(transaction, thread_id, &message_id)?.is_some() {
        return Ok(None);
    }
    let runs = control::runs(transaction, thread_id)?;
    let Some(source) = runs
        .iter()
        .find(|run| text(run, "id") == Some(source_run_id))
    else {
        return Ok(None);
    };
    let turns = records(
        transaction,
        "orchestration_v2_projection_provider_turns",
        thread_id,
    )?;
    let requests = records(
        transaction,
        "orchestration_v2_projection_runtime_requests",
        thread_id,
    )?;
    let records_read = Source {
        thread: &thread,
        runs: &runs,
        source,
        provider_turns: &turns,
        requests: &requests,
    };
    match model::held(&records_read, process_loss_count, now) {
        None => {}
        Some(Held::CrashLoop) => {
            tracing::warn!(
                thread = thread_id,
                run = source_run_id,
                "not continuing a run restarted too many times in a row"
            );
            return Ok(None);
        }
        Some(_) => return Ok(None),
    }
    // `restartStopRequested`: a Stop the restart cut short.
    let stopped: bool = transaction
        .prepare_cached(
            "SELECT EXISTS (SELECT 1 FROM orchestration_v2_projection_turn_items \
             WHERE thread_id = ?1 AND run_id = ?2 AND type = 'run_interrupt_request')",
        )?
        .query_row([thread_id, source_run_id], |row| row.get(0))?;
    if stopped {
        return Ok(None);
    }
    let attempts = records(
        transaction,
        "orchestration_v2_projection_run_attempts",
        thread_id,
    )?;
    let continuation = model::continuation(source, &runs, &turns, &attempts);
    let notification = model::notification(&continuation);
    Ok(Some(Message {
        message_id,
        text: continuation.text,
        attachments: Vec::new(),
        created_by: "agent".to_owned(),
        creation_source: "server".to_owned(),
        prepare: None,
        title_seed: None,
        queue: false,
        delivery_intent: None,
        notification: Some(notification),
        delegated_completion: None,
        restart_continuation_of: Some(source_run_id.to_owned()),
        manual_continuation_of: None,
        usage_limit_continuation_of: None,
        usage_limit_recovery_request_id: None,
        switch: None,
        fork: None,
        import: None,
        fresh_context: false,
        scheduled_task_id: None,
        explicit_queue: false,
        steer: None,
        sender_thread_id: None,
        explicit_steer: None,
        context: None,
        limit: None,
    }))
}

/// A user's retry of `source_run_id`, a client's message that continues it: the message
/// [`message`] would continue it with, whatever the project's `continueThreadsAfterServerUpdate`.
/// A retry is no crash loop, so how often the run was restarted in a row does not hold it back.
pub fn retry_message(
    transaction: &Transaction<'_>,
    thread_id: &str,
    source_run_id: &str,
    now: i64,
) -> rusqlite::Result<Option<Message>> {
    message(
        transaction,
        thread_id,
        source_run_id,
        Some(0),
        &|_| true,
        now,
    )
}

/// `retryContinuationStart`: queues the continuation again for a continuation run that failed
/// before its provider took the prompt, after a backoff (`start_retry_delay`), carrying the
/// crash count of the continuation before it (`retry_effect`). The delay when one was queued.
pub fn retry_start(
    transaction: &Transaction<'_>,
    thread_id: &str,
    run_id: &str,
    now: i64,
) -> rusqlite::Result<Option<i64>> {
    let runs = control::runs(transaction, thread_id)?;
    let Some(run) = runs.iter().find(|run| text(run, "id") == Some(run_id)) else {
        return Ok(None);
    };
    let delivered = delivered_attempts(records(
        transaction,
        "orchestration_v2_projection_provider_turns",
        thread_id,
    )?);
    let class = control::root_failure_class(transaction, run)?;
    let Some(delay) = start_retry_delay(run, &runs, &delivered, class.as_deref()) else {
        return Ok(None);
    };
    let previous: Option<String> = match previous_effect(run) {
        None => None,
        Some(effect_id) => transaction
            .prepare_cached(
                "SELECT payload_json FROM orchestration_v2_effect_outbox WHERE effect_id = ?1",
            )?
            .query_row([effect_id], |row| row.get(0))
            .optional()?,
    };
    let previous = previous.and_then(|text| serde_json::from_str::<Value>(&text).ok());
    crate::threads::effects::enqueue_at(
        transaction,
        &retry_command_id(run_id),
        thread_id,
        &[retry_effect(run_id, previous.as_ref())],
        &crate::threads::thread::iso(now + delay),
    )?;
    Ok(Some(delay))
}

impl super::Turns {
    /// Queues the continuation again for a continuation run that failed before its provider
    /// took the prompt, and runs the thread's effects once the backoff has passed.
    pub(super) fn retry_continuation_start(
        self: &std::sync::Arc<Self>,
        thread_id: &str,
        run_id: &str,
    ) {
        let now = jiff::Timestamp::now().as_millisecond();
        let queued = self
            .db
            .write(|transaction| retry_start(transaction, thread_id, run_id, now));
        match queued {
            Ok(Some(delay)) => {
                let (turns, thread_id) = (self.clone(), thread_id.to_owned());
                if let Ok(runtime) = tokio::runtime::Handle::try_current() {
                    runtime.spawn(async move {
                        tokio::time::sleep(std::time::Duration::from_millis(delay.unsigned_abs()))
                            .await;
                        turns.run_effects_later(&thread_id);
                    });
                }
            }
            Ok(None) => {}
            Err(error) => {
                tracing::warn!(%error, run = run_id, "a restart continuation retry was not queued");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use tern_server_threads_model::turns::continuation::{CONTINUE_PROMPT, SUMMARY};

    use super::*;
    use crate::db::Database;

    const THREAD: &str = r#"{"createdBy":"user","creationSource":"web","id":"t","projectId":"p","title":"Thread","providerInstanceId":"codex","modelSelection":{"instanceId":"codex","model":"gpt-5.5"},"runtimeMode":"full-access","interactionMode":"default","branch":null,"worktreePath":null,"pullRequests":[],"activeProviderThreadId":null,"lineage":{"parentThreadId":null,"relationshipToParent":null,"rootThreadId":"t"},"forkedFrom":null,"createdAt":"2026-12-02T07:56:46.080Z","updatedAt":"2026-12-02T07:56:46.080Z","archivedAt":null,"settledOverride":null,"settledAt":null,"snoozedUntil":null,"snoozedAt":null,"lastVisitedAt":null,"deletedAt":null}"#;

    /// A thread whose runs are `runs`, each `(ordinal, status, continues)`, ended a minute apart.
    fn thread_with(runs: &[(i64, &str, Option<i64>)]) -> (tempfile::TempDir, Database) {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(dir.path()).unwrap();
        let thread: Record = serde_json::from_str(THREAD).unwrap();
        db.write(|transaction| {
            crate::threads::thread::write(transaction, &thread)?;
            for &(ordinal, status, continues) in runs {
                let at = format!("2026-12-02T08:{ordinal:02}:00.000Z");
                let mut payload = json!({
                    "id": format!("r{ordinal}"), "threadId": "t", "ordinal": ordinal,
                    "status": status, "providerInstanceId": "codex",
                    "activeAttemptId": format!("r{ordinal}:1"), "userMessageId": format!("m{ordinal}"),
                    "requestedAt": at, "startedAt": at, "completedAt": at,
                });
                if let Some(source) = continues {
                    payload["restartContinuationOfRunId"] = json!(format!("r{source}"));
                }
                transaction.execute(
                    "INSERT INTO orchestration_v2_projection_runs (run_id, thread_id, ordinal, \
                     provider, status, requested_at, completed_at, payload_json, provider_instance_id) \
                     VALUES (?1, 't', ?2, 'codex', ?3, ?4, ?4, ?5, 'codex')",
                    rusqlite::params![format!("r{ordinal}"), ordinal, status, at, payload.to_string()],
                )?;
            }
            Ok::<_, rusqlite::Error>(())
        })
        .unwrap();
        (dir, db)
    }

    fn retried(db: &Database, run: &str) -> Option<Message> {
        let now = "2026-12-02T08:30:00Z"
            .parse::<jiff::Timestamp>()
            .unwrap()
            .as_millisecond();
        db.read(|transaction| retry_message(transaction, "t", run, now))
            .unwrap()
    }

    #[test]
    fn a_retry_continues_a_cancelled_run_as_the_server_would_whatever_the_setting() {
        let (_dir, db) = thread_with(&[(1, "cancelled", None)]);
        let retry = retried(&db, "r1").expect("a continuation");
        assert_eq!(retry.text, CONTINUE_PROMPT);
        assert_eq!(retry.restart_continuation_of.as_deref(), Some("r1"));
        assert_eq!(retry.notification.unwrap()["summary"], SUMMARY);
        // The automatic continuation waits for the setting; the retry does not.
        let automatic = db.read(|transaction| message(transaction, "t", "r1", None, &|_| false, 0));
        assert!(automatic.unwrap().is_none());
    }

    #[test]
    fn a_retry_is_not_held_back_by_restarts_in_a_row_but_by_a_later_run_or_an_archive() {
        // Cut three times in a row within minutes: the server stops continuing on its own.
        let (_dir, db) = thread_with(&[
            (1, "cancelled", None),
            (2, "cancelled", Some(1)),
            (3, "cancelled", Some(2)),
            (4, "cancelled", Some(3)),
        ]);
        assert!(
            db.read(|transaction| message(transaction, "t", "r4", None, &|_| true, 0))
                .unwrap()
                .is_none()
        );
        assert!(retried(&db, "r4").is_some());
        // An earlier run has a later one after it.
        assert!(retried(&db, "r3").is_none());
        db.write(|transaction| {
            transaction.execute(
                "UPDATE orchestration_v2_projection_threads SET payload_json = \
                 json_set(payload_json, '$.archivedAt', '2026-12-02T08:20:00.000Z')",
                [],
            )
        })
        .unwrap();
        assert!(retried(&db, "r4").is_none());
    }
}
