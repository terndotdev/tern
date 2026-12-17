//! Resuming a run by hand (`manualContinuationOfRunId`): a client's Resume of a run a usage
//! limit or Stop ended, as `Orchestrator.ts`'s `dispatchMessage` checks it and
//! `ProviderTurnStartService.ts` starts it. The message carries no text and shows a "Resumed
//! thread" notice; its run resumes the provider's native turn, or resends the message a
//! steering restart of the source never delivered (`unsentManualContinuationSource`).

use std::collections::{HashMap, HashSet};

use rusqlite::Transaction;
use serde_json::{Map, Value, json};

use crate::threads::control;
use crate::threads::thread::Thread;

pub use tern_server_threads_model::turns::start::RESUME_PROMPT;

/// The refusal of a Resume the thread can no longer take.
pub const REFUSED: &str = "This thread can no longer be resumed from that run.";

/// The notice a resumed run's message shows in place of its text.
pub fn notification() -> Value {
    json!({
        "source": { "kind": "system" },
        "outcome": "updated",
        "summary": "Resumed thread",
    })
}

fn text<'a>(record: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    record.get(key).and_then(Value::as_str)
}

/// Whether `source` of the thread can still be resumed, apart from the dispatch mode: it was
/// interrupted or stopped on a usage limit, it is the run that ran last, the thread is neither
/// archived nor deleted, and nothing waits on the user.
pub fn resumable(
    transaction: &Transaction<'_>,
    thread_id: &str,
    thread: &Thread,
    source: &str,
) -> rusqlite::Result<bool> {
    let runs = control::runs(transaction, thread_id)?;
    let Some(run) = runs.iter().find(|run| text(run, "id") == Some(source)) else {
        return Ok(false);
    };
    let ended = match text(run, "status") {
        Some("interrupted") => true,
        Some("failed") => {
            control::root_failure_class(transaction, run)?.as_deref() == Some("usage_limit")
        }
        _ => false,
    };
    if !ended
        || control::latest_executed(&runs).and_then(|latest| text(latest, "id")) != Some(source)
        || thread.archived()
        || thread.deleted()
    {
        return Ok(false);
    }
    let waiting = transaction
        .prepare_cached(
            "SELECT EXISTS (SELECT 1 FROM orchestration_v2_projection_runtime_requests \
               WHERE thread_id = ?1 AND status = 'pending')",
        )?
        .query_row([thread_id], |row| row.get::<_, bool>(0))?;
    Ok(!waiting)
}

fn records(
    transaction: &Transaction<'_>,
    table: &str,
    thread_id: &str,
) -> rusqlite::Result<Vec<Map<String, Value>>> {
    Ok(transaction
        .prepare_cached(&format!(
            "SELECT payload_json FROM orchestration_v2_projection_{table} WHERE thread_id = ?1"
        ))?
        .query_map([thread_id], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .filter_map(|text| serde_json::from_str(&text).ok())
        .collect())
}

/// `unsentManualContinuationSource`: the run of `run`'s chain of Resumes whose message never
/// reached the provider, because a steering restart replaced it after the provider last
/// accepted a turn. `None` when the provider took everything, so the run resumes natively.
pub fn unsent_source(
    transaction: &Transaction<'_>,
    thread_id: &str,
    run: &Map<String, Value>,
) -> rusqlite::Result<Option<Map<String, Value>>> {
    let Some(mut source_id) = text(run, "manualContinuationOfRunId").map(str::to_owned) else {
        return Ok(None);
    };
    let runs: HashMap<String, Map<String, Value>> = records(transaction, "runs", thread_id)?
        .into_iter()
        .filter_map(|run| Some((text(&run, "id")?.to_owned(), run)))
        .collect();
    let attempts = records(transaction, "run_attempts", thread_id)?;
    // `isDeliveredProviderTurn`.
    let accepted: HashSet<String> = records(transaction, "provider_turns", thread_id)?
        .iter()
        .filter(|turn| turn.get("promptDropped") != Some(&json!(true)))
        .filter_map(|turn| text(turn, "runAttemptId").map(str::to_owned))
        .collect();
    let latest = |run_id: &str, matches: &dyn Fn(&Map<String, Value>) -> bool| {
        attempts
            .iter()
            .filter(|attempt| text(attempt, "runId") == Some(run_id) && matches(attempt))
            .filter_map(|attempt| attempt.get("attemptOrdinal").and_then(Value::as_f64))
            .fold(0.0, f64::max)
    };
    let mut visited = HashSet::new();
    while visited.insert(source_id.clone()) {
        let Some(source) = runs.get(&source_id) else {
            return Ok(None);
        };
        let delivered = latest(&source_id, &|attempt| {
            text(attempt, "id").is_some_and(|id| accepted.contains(id))
        });
        // An accepted attempt delivered everything before it; only a later steering restart's
        // message is unsent.
        let restarted = latest(&source_id, &|attempt| {
            text(attempt, "reason") == Some("steering_restart")
        });
        if restarted > delivered {
            return Ok(Some(source.clone()));
        }
        if delivered > 0.0 {
            return Ok(None);
        }
        match text(source, "manualContinuationOfRunId") {
            None => return Ok(Some(source.clone())),
            Some(previous) => source_id = previous.to_owned(),
        }
    }
    Ok(None)
}
