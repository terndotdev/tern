//! Fresh contexts (`contextBoundary.ts` and the provider thread choices in `Orchestrator.ts`): a
//! run with `freshContext` starts a new native conversation, and the runs before it never reach a
//! provider again. A scheduled task's fresh run is a side conversation instead: it moves no
//! boundary, and the thread's next message goes back to the conversation it left.
//!
//! What that decides of the runs and provider threads read is `tern-server-threads-model`'s
//! `turns::boundary`; this reads them, with the first prompt of each fresh run it asks about.

use rusqlite::Transaction;
use serde_json::{Map, Value};
pub use tern_server_threads_model::turns::boundary::predates;
use tern_server_threads_model::turns::boundary::{
    boundary_ordinal, is_fresh, latest_conversation, may_continue, scheduled_prompt,
};

use super::rollback::{record, records};

type Record = Map<String, Value>;

fn text<'a>(record: &'a Record, key: &str) -> Option<&'a str> {
    record.get(key).and_then(Value::as_str)
}

fn ordinal(record: &Record, key: &str) -> Option<i64> {
    record.get(key).and_then(Value::as_i64)
}

/// `isScheduledFreshRun`: a fresh run whose first prompt a scheduled task sent.
pub fn is_scheduled_fresh_run(
    transaction: &Transaction<'_>,
    thread_id: &str,
    run: &Record,
) -> rusqlite::Result<bool> {
    if !is_fresh(run) {
        return Ok(false);
    }
    // A steering restart replaces `userMessageId`; the run's first prompt still records its
    // origin.
    let prompt = match record(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_turn_items \
         WHERE thread_id = ?1 AND run_id = ?2 AND type = 'user_message' \
         ORDER BY ordinal ASC LIMIT 1",
        [thread_id, text(run, "id").unwrap_or_default()],
    )? {
        Some(prompt) => Some(prompt),
        None => record(
            transaction,
            "SELECT payload_json FROM orchestration_v2_projection_turn_items \
             WHERE thread_id = ?1 AND type = 'user_message' \
               AND json_extract(payload_json, '$.messageId') = ?2 \
             ORDER BY ordinal ASC LIMIT 1",
            [thread_id, text(run, "userMessageId").unwrap_or_default()],
        )?,
    };
    Ok(scheduled_prompt(prompt.as_ref()))
}

/// `contextBoundaryOrdinal`: the ordinal of the latest started fresh run, 0 for none.
pub fn ordinal_of(transaction: &Transaction<'_>, thread_id: &str) -> rusqlite::Result<i64> {
    let fresh = records(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_runs WHERE thread_id = ?1 \
           AND json_extract(payload_json, '$.freshContext') IS 1 ORDER BY ordinal ASC",
        [thread_id],
    )?;
    boundary_ordinal(&fresh, |run| {
        is_scheduled_fresh_run(transaction, thread_id, run)
    })
}

/// Whether a scheduled fresh run started the provider thread.
fn started_by_scheduled_fresh_run(
    transaction: &Transaction<'_>,
    thread_id: &str,
    provider_thread: &Record,
) -> rusqlite::Result<bool> {
    let Some(first) = ordinal(provider_thread, "firstRunOrdinal") else {
        return Ok(false);
    };
    let run = record(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_runs \
         WHERE thread_id = ?1 AND ordinal = ?2",
        rusqlite::params![thread_id, first],
    )?;
    match run {
        Some(run) => is_scheduled_fresh_run(transaction, thread_id, &run),
        None => Ok(false),
    }
}

/// `conversationProviderThread`: the provider thread a message continues. That is the active
/// one, unless a scheduled fresh run started it or it predates the boundary; then the latest
/// root provider thread of the conversation.
pub fn conversation_provider_thread(
    transaction: &Transaction<'_>,
    thread_id: &str,
    active_id: Option<&str>,
) -> rusqlite::Result<Option<Record>> {
    let Some(active_id) = active_id else {
        return Ok(None);
    };
    let Some(active) = record(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_provider_threads \
         WHERE provider_thread_id = ?1",
        [active_id],
    )?
    else {
        return Ok(None);
    };
    let boundary = ordinal_of(transaction, thread_id)?;
    if !started_by_scheduled_fresh_run(transaction, thread_id, &active)?
        && !predates(&active, boundary)
    {
        return Ok(Some(active));
    }
    let mut candidates = Vec::new();
    for candidate in records(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_provider_threads \
         WHERE thread_id = ?1 AND owner_node_id IS NULL ORDER BY rowid ASC",
        [thread_id],
    )? {
        if may_continue(&candidate, thread_id, boundary)
            && !started_by_scheduled_fresh_run(transaction, thread_id, &candidate)?
        {
            candidates.push(candidate);
        }
    }
    Ok(Some(latest_conversation(candidates, active)))
}
