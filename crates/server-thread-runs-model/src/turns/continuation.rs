//! What continuing a run a restart cut short decides (`RestartContinuation.continueRestartedRun`),
//! from the records `tern-server-threads`' `turns::continuation` reads for it: whether the run is
//! continued at all (`held`: not a continuation source, a thread that waits, a turn that ended,
//! a request that waits for an answer, a later run, another provider instance or a crash loop),
//! the message's id, text and notice (`message_id`, `continuation`, `notification`), and when a
//! continuation that failed before its provider took the prompt starts again
//! (`start_retry_delay`, `retry_effect`).
//!
//! A run whose background work the restart cut carries a note of it (`restart_note`): the note
//! leads the continue prompt, or is the whole message when the run had ended on its own. The
//! notice's summary names no product: upstream's names T3 Code, which tern does not show.
//!
//! Whether a Stop reached the run is read only once `held` lets the run through, and the run
//! attempts only after that, as upstream reads them; the caller keeps that order.

use serde_json::{Map, Value, json};
use tern_server_wire::time::parse_millis;

use super::recovery::continuation_id;
use super::restart_note;
use crate::threads::plan::Effect;

/// `CONTINUE_PROMPT`.
pub const CONTINUE_PROMPT: &str = "Continue where you left off. Your last turn was cut short, so a command or other action it started may have finished or may still be running. Before you repeat one that changes state, confirm it did not take effect and is not still running; if you cannot tell, say so instead of repeating it.";

/// The notice's summary, where upstream's says "T3 Code restarted and resumed this turn".
pub const SUMMARY: &str = "The server restarted and resumed this turn";

/// The summary for a run that had ended, where upstream's says "T3 Code restarted and stopped
/// background work".
pub const STOPPED_SUMMARY: &str = "The server restarted and stopped background work";

/// The most continuations in a row of one turn, and the most process losses it may cause.
pub const MAX_CONTINUATION_CHAIN: i64 = 3;
/// `CONTINUATION_START_RETRY_DELAYS_MS`.
pub const START_RETRY_DELAYS_MS: [i64; 2] = [60_000, 180_000];
/// How far back from the source run's end the continuations in a row are counted.
pub const CONTINUATION_LOOP_WINDOW_MS: i64 = 5 * 60 * 1_000;

pub type Record = Map<String, Value>;

fn text<'a>(record: &'a Record, key: &str) -> Option<&'a str> {
    record.get(key).and_then(Value::as_str)
}

fn millis(value: Option<&Value>) -> Option<i64> {
    value.and_then(Value::as_str).and_then(parse_millis)
}

/// `continueThreadsAfterServerUpdate`, as the settings of the project resolve it: whether its
/// threads continue a turn a restart cut short.
pub fn continues(settings: &Value, project_id: &str) -> bool {
    settings["projectSettingsOverrides"][project_id]["continueThreadsAfterServerUpdate"]
        .as_bool()
        .or_else(|| settings["continueThreadsAfterServerUpdate"].as_bool())
        .unwrap_or(true)
}

/// The id of the message that continues `source_run_id`, whose presence means it was sent.
pub fn message_id(source_run_id: &str) -> String {
    format!("message:restart-continuation:{source_run_id}")
}

/// The id of the command that sends that message.
pub fn command_id(source_run_id: &str) -> String {
    format!("command:restart-continuation:{source_run_id}")
}

/// Why a run a restart cut short is not continued.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Held {
    /// Neither a run the restart cancelled or left waiting on work it awaited, nor a
    /// continuation that failed before its provider took the prompt.
    NotSource,
    /// `restartContinuationBlocked`: the thread is archived, deleted, settled or snoozed.
    Blocked,
    /// The run's turn had ended before the restart, and the run left no note to send.
    Ended,
    /// A request of the thread waits for an answer a message cannot give.
    Waiting,
    /// A run that started after it supersedes it.
    Superseded,
    /// The thread moved to another provider instance.
    OtherProvider,
    /// The turn keeps crashing the server, which would otherwise restart it forever.
    CrashLoop,
}

/// The records `continueRestartedRun` decides on before it asks whether a Stop reached the run.
pub struct Source<'a> {
    pub thread: &'a Record,
    pub runs: &'a [Record],
    /// The run to continue, one of `runs`.
    pub source: &'a Record,
    pub provider_turns: &'a [Record],
    pub requests: &'a [Record],
}

/// Why `source` is not continued, or `None` when it may be. `process_loss_count` is the
/// continue effect's `processLossCount`: `Some(0)` for a user's retry, which is no crash loop;
/// with none, the continuations in a row within the window count instead.
pub fn held(records: &Source<'_>, process_loss_count: Option<i64>, now: i64) -> Option<Held> {
    let Source {
        thread,
        runs,
        source,
        provider_turns: turns,
        requests,
    } = *records;
    let source_run_id = text(source, "id");
    let attempt = source.get("activeAttemptId");
    let status = text(source, "status").unwrap_or_default();
    // `isRestartContinuationSource` or `continuationFailedBeforePrompt`.
    let failed_before_prompt = status == "failed"
        && source.contains_key("restartContinuationOfRunId")
        && !turns.iter().any(|turn| {
            turn.get("runAttemptId") == attempt && turn.get("promptDropped") != Some(&json!(true))
        });
    if !restart_note::is_restart_continuation_source(source, turns) && !failed_before_prompt {
        return Some(Held::NotSource);
    }
    let settled = restart_note::is_restart_note_source(source, turns);
    // `restartContinuationBlocked`.
    let snoozed = millis(thread.get("snoozedUntil")).is_some_and(|until| until > now);
    if !thread.get("archivedAt").is_none_or(Value::is_null)
        || !thread.get("deletedAt").is_none_or(Value::is_null)
        || thread.get("settledOverride") == Some(&json!("settled"))
        || snoozed
    {
        return Some(Held::Blocked);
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
        return Some(Held::Ended);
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
        return Some(Held::Waiting);
    }
    // A run cancelled before it started supersedes nothing.
    let cancelled_before_start =
        |run: &Record| text(run, "status") == Some("cancelled") && restart_note::never_started(run);
    if runs.iter().any(|run| {
        text(run, "id") != source_run_id
            && text(run, "status") != Some("queued")
            && !cancelled_before_start(run)
            && restart_note::ran_after(run, source)
    }) {
        return Some(Held::Superseded);
    }
    if thread.get("providerInstanceId") != source.get("providerInstanceId") {
        return Some(Held::OtherProvider);
    }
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
    too_many.then_some(Held::CrashLoop)
}

/// What the continuation of a run says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Continuation {
    /// The message's text: the continue prompt, led by the note of the work the restart cut,
    /// or the note alone when the run had ended on its own.
    pub text: String,
    /// The notice's summary.
    pub summary: &'static str,
}

/// The continuation of `source`, from the thread's runs, provider turns and run attempts.
pub fn continuation(
    source: &Record,
    runs: &[Record],
    provider_turns: &[Record],
    attempts: &[Record],
) -> Continuation {
    let (work, note_settled) =
        restart_note::restart_continuation_note(source, runs, provider_turns, attempts);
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
    Continuation { text, summary }
}

/// The notice the continuation shows in place of a user's message.
pub fn notification(continuation: &Continuation) -> Value {
    json!({
        "source": { "kind": "system" },
        "outcome": "updated",
        "summary": continuation.summary,
        "detail": continuation.text,
    })
}

/// The run attempts whose provider turn took the prompt.
pub fn delivered_attempts(provider_turns: Vec<Record>) -> Vec<String> {
    provider_turns
        .into_iter()
        .filter(|turn| turn.get("promptDropped") != Some(&json!(true)))
        .filter_map(|turn| text(&turn, "runAttemptId").map(str::to_owned))
        .collect()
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

/// The continue effect of the run `run` continues, whose request carries the crash count a
/// start retry keeps.
pub fn previous_effect(run: &Record) -> Option<String> {
    text(run, "restartContinuationOfRunId").map(continuation_id)
}

/// The command that queues a start retry of `run_id`.
pub fn retry_command_id(run_id: &str) -> String {
    format!("command:restart-continuation-retry:{run_id}")
}

/// `retryContinuationStart`'s effect: the continuation queued again for `run_id`. A start retry
/// is not a crash, so it carries the crash count of the continuation before it, whose request is
/// `previous` (`previous_effect`).
pub fn retry_effect(run_id: &str, previous: Option<&Value>) -> Effect {
    let loss = previous
        .filter(|request| request["type"] == "provider-runtime.continue")
        .and_then(|request| request["processLossCount"].as_i64());
    let mut request = json!({ "type": "provider-runtime.continue", "sourceRunId": run_id });
    if let Some(loss) = loss {
        request["processLossCount"] = json!(loss);
    }
    Effect {
        id: continuation_id(run_id),
        request,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
