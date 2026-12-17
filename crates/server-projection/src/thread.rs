//! A thread's projection row: `OrchestrationV2AppThreadJson` in `payload_json`, with the columns
//! `ProjectionStoreV2.apply` writes beside it. The payload itself, and how a command changes it,
//! is `tern-server-projection-model`'s `thread`.

use rusqlite::{OptionalExtension, Transaction, params};
use serde_json::{Map, Value};

pub use tern_server_projection_model::thread::{Thread, Unreadable, field_order};
pub use tern_server_wire::time::{iso, parse_millis};

/// `getThread`: the stored thread, deleted ones included. `Err` when its payload cannot be
/// written back exactly.
pub fn read(
    transaction: &Transaction<'_>,
    thread_id: &str,
) -> rusqlite::Result<Option<Result<Thread, Unreadable>>> {
    let payload: Option<String> = transaction
        .prepare_cached(
            "SELECT payload_json FROM orchestration_v2_projection_threads WHERE thread_id = ?1",
        )?
        .query_row([thread_id], |row| row.get(0))
        .optional()?;
    Ok(payload.map(|payload| Thread::decode(&payload)))
}

/// `ProjectionStoreV2.apply` for a thread event: the row from the encoded payload.
/// A new fork keeps which of its source's runs it inherited, as they were when it forked
/// (`fork_run_ids_json`, which `thread.created` sets).
pub fn record_fork_runs(
    transaction: &Transaction<'_>,
    payload: &Map<String, Value>,
) -> rusqlite::Result<()> {
    let Some(fork) = payload
        .get("forkedFrom")
        .filter(|fork| fork["type"] == "run")
    else {
        return Ok(());
    };
    transaction
        .prepare_cached(
            "UPDATE orchestration_v2_projection_threads SET fork_run_ids_json = ( \
               SELECT json_group_array(run_id) FROM orchestration_v2_projection_runs \
               WHERE thread_id = ?2 AND ordinal <= ( \
                 SELECT ordinal FROM orchestration_v2_projection_runs \
                 WHERE thread_id = ?2 AND run_id = ?3) \
                 AND status <> 'rolled_back') \
             WHERE thread_id = ?1 AND fork_run_ids_json IS NULL",
        )?
        .execute(params![
            payload.get("id").and_then(Value::as_str),
            fork["threadId"].as_str(),
            fork["runId"].as_str(),
        ])?;
    Ok(())
}

pub fn write(transaction: &Transaction<'_>, payload: &Map<String, Value>) -> rusqlite::Result<()> {
    let text = |key: &str| payload.get(key).and_then(Value::as_str);
    transaction
        .prepare_cached(
            "INSERT INTO orchestration_v2_projection_threads (thread_id, project_id, title, \
             default_provider, provider_instance_id, runtime_mode, interaction_mode, \
             active_provider_thread_id, created_at, updated_at, archived_at, deleted_at, payload_json) \
             VALUES (?1, ?2, ?3, ?4, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12) \
             ON CONFLICT(thread_id) DO UPDATE SET project_id = excluded.project_id, \
             title = excluded.title, default_provider = excluded.default_provider, \
             provider_instance_id = excluded.provider_instance_id, \
             runtime_mode = excluded.runtime_mode, interaction_mode = excluded.interaction_mode, \
             active_provider_thread_id = excluded.active_provider_thread_id, \
             created_at = excluded.created_at, updated_at = excluded.updated_at, \
             archived_at = excluded.archived_at, deleted_at = excluded.deleted_at, \
             payload_json = excluded.payload_json",
        )?
        .execute(params![
            text("id"),
            text("projectId"),
            text("title"),
            text("providerInstanceId"),
            text("runtimeMode"),
            text("interactionMode"),
            text("activeProviderThreadId"),
            text("createdAt"),
            text("updatedAt"),
            text("archivedAt"),
            text("deletedAt"),
            Value::Object(payload.clone()).to_string(),
        ])?;
    Ok(())
}
