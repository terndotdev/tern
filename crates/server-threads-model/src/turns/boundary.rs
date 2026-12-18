//! What a fresh context decides, ported from `contextBoundary.ts` and the provider thread choices
//! in `Orchestrator.ts`, from the runs and provider threads `tern-server-threads`' `boundary`
//! reads and hands in: a run with `freshContext` starts a new native conversation, and the runs
//! before it never reach a provider again. A scheduled task's fresh run is a side conversation
//! instead: it moves no boundary, and the thread's next message goes back to the conversation it
//! left.
//!
//! Whether a run's first prompt came from a scheduled task needs the thread's turn items, so the
//! caller answers it through a closure, asked only where the reads it stands for happened before.

use serde_json::{Map, Value};

type Record = Map<String, Value>;

fn text<'a>(record: &'a Record, key: &str) -> Option<&'a str> {
    record.get(key).and_then(Value::as_str)
}

fn ordinal(record: &Record, key: &str) -> Option<i64> {
    record.get(key).and_then(Value::as_i64)
}

/// Whether the run started a fresh context, the first half of `isScheduledFreshRun`: only such a
/// run's first prompt is read.
pub fn is_fresh(run: &Record) -> bool {
    run.get("freshContext") == Some(&Value::Bool(true))
}

/// Whether a fresh run's first prompt, if it has one, came from a scheduled task.
pub fn scheduled_prompt(prompt: Option<&Record>) -> bool {
    prompt.is_some_and(|prompt| prompt.contains_key("scheduledTaskId"))
}

/// Whether a fresh run may set the boundary before the scheduled check: it left the queue and was
/// not cancelled before it started (`cancelledBeforeStart`). A restart continuation that was
/// cancelled still counts, since the run it continues had started.
pub fn may_move_boundary(run: &Record) -> bool {
    let status = text(run, "status");
    let cancelled_before_start = status == Some("cancelled")
        && run.get("startedAt").is_none_or(Value::is_null)
        && !run.contains_key("restartContinuationOfRunId");
    status != Some("queued") && !cancelled_before_start
}

/// `contextBoundaryOrdinal`: the ordinal of the latest started fresh run, 0 for none, from the
/// thread's fresh runs in ordinal order. `scheduled` says whether a scheduled task sent a run's
/// first prompt; it is asked only of a run that would otherwise move the boundary further.
pub fn boundary_ordinal<'a, E>(
    fresh: impl IntoIterator<Item = &'a Record>,
    mut scheduled: impl FnMut(&Record) -> Result<bool, E>,
) -> Result<i64, E> {
    let mut boundary = 0;
    for run in fresh {
        let at = ordinal(run, "ordinal").unwrap_or(0);
        if may_move_boundary(run) && at > boundary && !scheduled(run)? {
            boundary = at;
        }
    }
    Ok(boundary)
}

/// `providerThreadPredatesBoundary`.
pub fn predates(provider_thread: &Record, boundary: i64) -> bool {
    boundary > 0 && ordinal(provider_thread, "firstRunOrdinal").is_none_or(|first| first < boundary)
}

/// Whether a root provider thread may carry the thread's conversation, before the scheduled
/// check: it belongs to the thread, ran a run and started after the boundary.
pub fn may_continue(candidate: &Record, thread_id: &str, boundary: i64) -> bool {
    text(candidate, "appThreadId") == Some(thread_id)
        && ordinal(candidate, "lastRunOrdinal").is_some()
        && !predates(candidate, boundary)
}

/// The conversation a message goes back to when the active provider thread does not carry it:
/// of the candidates that passed, the one with the latest run, the earliest read on a tie, else
/// the active one.
pub fn latest_conversation(mut candidates: Vec<Record>, active: Record) -> Record {
    // A stable sort, newest conversation first.
    candidates.sort_by_key(|candidate| -ordinal(candidate, "lastRunOrdinal").unwrap_or(0));
    candidates.into_iter().next().unwrap_or(active)
}
