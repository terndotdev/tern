//! The `provider-runtime.continue` effect a restart's recovery queues
//! (`RestartContinuation.continueRestartedRun`): once the checks pass, the thread gets an
//! automatic message that asks the agent to continue the turn the restart cut short, shown as a
//! notice in place of a user's message.
//!
//! A run whose background work the restart cut carries a note of it (`restart_note`): the note
//! leads the continue prompt, or is the whole message when the run had ended on its own. The
//! notice's summary names no product: upstream's names T3 Code, which tern does not show.

use rusqlite::{OptionalExtension, Transaction};
use serde_json::{Map, Value, json};

use super::intake::Message;
use super::restart_note;
use crate::threads::control;

/// `CONTINUE_PROMPT`.
pub const CONTINUE_PROMPT: &str = "Continue where you left off. Your last turn was cut short, so a command or other action it started may have finished or may still be running. Before you repeat one that changes state, confirm it did not take effect and is not still running; if you cannot tell, say so instead of repeating it.";

/// The notice's summary, where upstream's says "T3 Code restarted and resumed this turn".
pub const SUMMARY: &str = "The server restarted and resumed this turn";

/// The summary for a run that had ended, where upstream's says "T3 Code restarted and stopped
/// background work".
pub const STOPPED_SUMMARY: &str = "The server restarted and stopped background work";

const MAX_CONTINUATION_CHAIN: i64 = 3;
/// `CONTINUATION_START_RETRY_DELAYS_MS`.
const START_RETRY_DELAYS_MS: [i64; 2] = [60_000, 180_000];
const CONTINUATION_LOOP_WINDOW_MS: i64 = 5 * 60 * 1_000;

type Record = Map<String, Value>;

fn text<'a>(record: &'a Record, key: &str) -> Option<&'a str> {
    record.get(key).and_then(Value::as_str)
}

fn millis(value: Option<&Value>) -> Option<i64> {
    value
        .and_then(Value::as_str)
        .and_then(|at| at.parse::<jiff::Timestamp>().ok())
        .map(|at| at.as_millisecond())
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
    let message_id = format!("message:restart-continuation:{source_run_id}");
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
    let attempt = source.get("activeAttemptId");
    let status = text(source, "status").unwrap_or_default();
    // `isRestartContinuationSource` or `continuationFailedBeforePrompt`.
    let failed_before_prompt = status == "failed"
        && source.contains_key("restartContinuationOfRunId")
        && !turns.iter().any(|turn| {
            turn.get("runAttemptId") == attempt && turn.get("promptDropped") != Some(&json!(true))
        });
    if !restart_note::is_restart_continuation_source(source, &turns) && !failed_before_prompt {
        return Ok(None);
    }
    let settled = restart_note::is_restart_note_source(source, &turns);
    // `restartContinuationBlocked`.
    let snoozed = millis(thread.get("snoozedUntil")).is_some_and(|until| until > now);
    if !thread.get("archivedAt").is_none_or(Value::is_null)
        || !thread.get("deletedAt").is_none_or(Value::is_null)
        || thread.get("settledOverride") == Some(&json!("settled"))
        || snoozed
    {
        return Ok(None);
    }
    let turn = turns
        .iter()
        .filter(|turn| !attempt.is_none_or(Value::is_null) && turn.get("runAttemptId") == attempt)
        .max_by_key(|turn| turn["ordinal"].as_i64().unwrap_or_default());
    if !settled
        && turn.is_some_and(|turn| {
            matches!(
                text(turn, "status"),
                Some("completed" | "failed" | "interrupted")
            )
        })
    {
        return Ok(None);
    }
    let waiting = requests.iter().any(|request| {
        let not_resumable = request["responseCapability"]["type"] == "not_resumable";
        !matches!(
            text(request, "kind"),
            Some("dynamic_tool_call" | "auth_refresh")
        ) && request["responseCapability"]["type"] != "message"
            && (text(request, "status") == Some("pending")
                || (matches!(text(request, "status"), Some("expired" | "cancelled"))
                    && not_resumable
                    && turn.is_some_and(|turn| turn.get("id") == request.get("providerTurnId"))))
    });
    if waiting {
        return Ok(None);
    }
    // A run cancelled before it started supersedes nothing.
    let cancelled_before_start =
        |run: &Record| text(run, "status") == Some("cancelled") && restart_note::never_started(run);
    if runs.iter().any(|run| {
        text(run, "id") != Some(source_run_id)
            && text(run, "status") != Some("queued")
            && !cancelled_before_start(run)
            && restart_note::ran_after(run, source)
    }) {
        return Ok(None);
    }
    if thread.get("providerInstanceId") != source.get("providerInstanceId") {
        return Ok(None);
    }
    // A turn that keeps crashing the server would otherwise restart it forever.
    let window_start = millis(source.get("completedAt").filter(|at| !at.is_null()))
        .or_else(|| millis(source.get("requestedAt")))
        .unwrap_or_default()
        - CONTINUATION_LOOP_WINDOW_MS;
    let mut chain = 0;
    let mut current = Some(source);
    while let Some(run) = current {
        let Some(previous) = text(run, "restartContinuationOfRunId") else {
            break;
        };
        if chain >= MAX_CONTINUATION_CHAIN
            || millis(run.get("requestedAt")).unwrap_or_default() < window_start
        {
            break;
        }
        chain += 1;
        current = runs.iter().find(|run| text(run, "id") == Some(previous));
    }
    let too_many = match process_loss_count {
        None => chain >= MAX_CONTINUATION_CHAIN,
        Some(count) => count > MAX_CONTINUATION_CHAIN,
    };
    if too_many {
        tracing::warn!(
            thread = thread_id,
            run = source_run_id,
            "not continuing a run restarted too many times in a row"
        );
        return Ok(None);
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
    let (work, note_settled) =
        restart_note::restart_continuation_note(source, &runs, &turns, &attempts);
    let text = if work.is_empty() {
        CONTINUE_PROMPT.to_owned()
    } else if note_settled {
        restart_note::note(&work)
    } else {
        format!("{}\n\n{CONTINUE_PROMPT}", restart_note::note(&work))
    };
    let summary = if note_settled {
        STOPPED_SUMMARY
    } else {
        SUMMARY
    };
    Ok(Some(Message {
        message_id,
        text: text.clone(),
        attachments: Vec::new(),
        created_by: "agent".to_owned(),
        creation_source: "server".to_owned(),
        prepare: None,
        title_seed: None,
        queue: false,
        delivery_intent: None,
        notification: Some(json!({
            "source": { "kind": "system" },
            "outcome": "updated",
            "summary": summary,
            "detail": text,
        })),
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

/// `continuationFailedBeforePrompt`: a continuation that failed before its provider took the
/// prompt.
fn failed_before_prompt(run: &Record, delivered_attempts: &[String]) -> bool {
    text(run, "status") == Some("failed")
        && run.contains_key("restartContinuationOfRunId")
        && !text(run, "activeAttemptId")
            .is_some_and(|attempt| delivered_attempts.iter().any(|id| id == attempt))
}

/// `continuationStartRetryDelayMs`: how long to wait before starting again a continuation that
/// failed before its provider took the prompt, `None` to let it fail. Each continuation in the
/// chain that failed the same way counts.
pub fn start_retry_delay(
    run: &Record,
    runs: &[Record],
    delivered_attempts: &[String],
    failure_class: Option<&str>,
) -> Option<i64> {
    if !failed_before_prompt(run, delivered_attempts) {
        return None;
    }
    // These fail the same way however often they start.
    if matches!(
        failure_class,
        Some("usage_limit" | "permission_error" | "validation_error")
    ) {
        return None;
    }
    let mut failed_starts = 0;
    let mut current = Some(run);
    while let Some(candidate) = current.filter(|run| failed_before_prompt(run, delivered_attempts))
    {
        failed_starts += 1;
        let previous = text(candidate, "restartContinuationOfRunId");
        current = runs.iter().find(|run| text(run, "id") == previous);
    }
    START_RETRY_DELAYS_MS.get(failed_starts - 1).copied()
}

/// `retryContinuationStart`: queues the continuation again for a continuation run that failed
/// before its provider took the prompt, after a backoff. A start retry is not a crash, so it
/// carries the crash count of the continuation before it. The delay when one was queued.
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
    let delivered: Vec<String> = records(
        transaction,
        "orchestration_v2_projection_provider_turns",
        thread_id,
    )?
    .into_iter()
    .filter(|turn| turn.get("promptDropped") != Some(&json!(true)))
    .filter_map(|turn| text(&turn, "runAttemptId").map(str::to_owned))
    .collect();
    let class = control::root_failure_class(transaction, run)?;
    let Some(delay) = start_retry_delay(run, &runs, &delivered, class.as_deref()) else {
        return Ok(None);
    };
    let previous: Option<String> = match text(run, "restartContinuationOfRunId") {
        None => None,
        Some(previous) => transaction
            .prepare_cached(
                "SELECT payload_json FROM orchestration_v2_effect_outbox WHERE effect_id = ?1",
            )?
            .query_row([format!("effect:restart-continuation:{previous}")], |row| {
                row.get(0)
            })
            .optional()?,
    };
    let loss = previous
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .filter(|request| request["type"] == "provider-runtime.continue")
        .and_then(|request| request["processLossCount"].as_i64());
    let mut request = json!({ "type": "provider-runtime.continue", "sourceRunId": run_id });
    if let Some(loss) = loss {
        request["processLossCount"] = json!(loss);
    }
    crate::threads::effects::enqueue_at(
        transaction,
        &format!("command:restart-continuation-retry:{run_id}"),
        thread_id,
        &[crate::threads::decide::Effect {
            id: format!("effect:restart-continuation:{run_id}"),
            request,
        }],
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

    fn run(id: &str, status: &str, continues: Option<&str>) -> Record {
        let mut run = json!({ "id": id, "status": status, "activeAttemptId": format!("{id}:1") });
        if let Some(source) = continues {
            run["restartContinuationOfRunId"] = json!(source);
        }
        run.as_object().unwrap().clone()
    }

    #[test]
    fn a_continuation_that_failed_before_its_prompt_starts_again_twice() {
        let cut = run("r1", "cancelled", None);
        let first = run("r2", "failed", Some("r1"));
        let second = run("r3", "failed", Some("r2"));
        let third = run("r4", "failed", Some("r3"));
        let runs = vec![cut, first.clone(), second.clone(), third.clone()];
        assert_eq!(start_retry_delay(&first, &runs, &[], None), Some(60_000));
        assert_eq!(start_retry_delay(&second, &runs, &[], None), Some(180_000));
        assert_eq!(start_retry_delay(&third, &runs, &[], None), None);
    }

    #[test]
    fn a_continuation_the_provider_took_or_that_fails_alike_is_not_started_again() {
        let first = run("r2", "failed", Some("r1"));
        let runs = vec![first.clone()];
        assert_eq!(
            start_retry_delay(&first, &runs, &["r2:1".to_owned()], None),
            None
        );
        assert_eq!(
            start_retry_delay(&first, &runs, &[], Some("usage_limit")),
            None
        );
        let plain = run("r5", "failed", None);
        assert_eq!(
            start_retry_delay(&plain, std::slice::from_ref(&plain), &[], None),
            None
        );
    }
}
