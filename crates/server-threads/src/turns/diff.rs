//! `orchestration.getTurnDiff` and `getFullThreadDiff`: `tern-server-vcs`'s
//! [`Checkpoints::turn_diff`](crate::vcs::checkpoints::Checkpoints::turn_diff) diffs the
//! checkpoint refs on the thread's checkpoint context (`ProjectionStore.getCheckpointContext`)
//! read here.
//!
//! As upstream's `ThreadManagementService` does, a pending V1 transcript is imported first; a
//! thread that is missing or whose import fails is passed as none, which the query answers as a
//! thread it cannot find.

use rusqlite::{OptionalExtension, Transaction};
use serde_json::{Value, json};

use super::Turns;
use crate::threads::Answer;

/// `getCheckpointContext`: the thread's runs, checkpoint scopes and checkpoints, or `None` for a
/// missing thread.
pub fn context(transaction: &Transaction<'_>, thread_id: &str) -> rusqlite::Result<Option<Value>> {
    let found: Option<i64> = transaction
        .prepare_cached(
            "SELECT 1 FROM orchestration_v2_projection_threads WHERE thread_id = ?1 LIMIT 1",
        )?
        .query_row([thread_id], |row| row.get(0))
        .optional()?;
    if found.is_none() {
        return Ok(None);
    }
    let runs = transaction
        .prepare_cached(
            "SELECT run_id, ordinal, status FROM orchestration_v2_projection_runs \
             WHERE thread_id = ?1 ORDER BY ordinal ASC",
        )?
        .query_map([thread_id], |row| {
            Ok(json!({
                "id": row.get::<_, String>(0)?,
                "ordinal": row.get::<_, i64>(1)?,
                "status": row.get::<_, String>(2)?,
            }))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let scopes = transaction
        .prepare_cached(
            "SELECT scope_id, run_id, kind, json_extract(payload_json, '$.cwd'), \
               json_extract(payload_json, '$.label'), \
               json_extract(payload_json, '$.repositoryPath') \
             FROM orchestration_v2_projection_checkpoint_scopes \
             WHERE thread_id = ?1 ORDER BY ordinal_within_parent ASC, scope_id ASC",
        )?
        .query_map([thread_id], |row| {
            Ok(json!({
                "id": row.get::<_, String>(0)?,
                "runId": row.get::<_, Option<String>>(1)?,
                "kind": row.get::<_, String>(2)?,
                "cwd": row.get::<_, Option<String>>(3)?,
                "label": row.get::<_, Option<String>>(4)?,
                "repositoryPath": row.get::<_, Option<String>>(5)?,
            }))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let checkpoints = transaction
        .prepare_cached(
            "SELECT scope_id, run_id, ordinal_within_scope, app_run_ordinal, status, \
               json_extract(payload_json, '$.ref') \
             FROM orchestration_v2_projection_checkpoints \
             WHERE thread_id = ?1 ORDER BY scope_id ASC, ordinal_within_scope ASC",
        )?
        .query_map([thread_id], |row| {
            Ok(json!({
                "scopeId": row.get::<_, String>(0)?,
                "runId": row.get::<_, Option<String>>(1)?,
                "ordinalWithinScope": row.get::<_, i64>(2)?,
                "appRunOrdinal": row.get::<_, Option<i64>>(3)?,
                "status": row.get::<_, String>(4)?,
                "ref": row.get::<_, Option<String>>(5)?,
            }))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(Some(
        json!({ "runs": runs, "checkpointScopes": scopes, "checkpoints": checkpoints }),
    ))
}

impl Turns {
    /// `orchestration.getTurnDiff` or `orchestration.getFullThreadDiff` (`method`).
    pub async fn turn_diff(
        &self,
        legacy: &crate::legacy::Legacy,
        method: &str,
        payload: Option<Value>,
    ) -> Answer {
        let thread_id = payload
            .as_ref()
            .and_then(|payload| payload.get("threadId"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        let context = match &thread_id {
            Some(thread_id) if legacy.ensure(thread_id).is_ok() => {
                let thread_id = thread_id.clone();
                let db = self.db.clone();
                tokio::task::spawn_blocking(move || db.read(|tx| context(tx, &thread_id)))
                    .await
                    .ok()
                    .and_then(Result::ok)
                    .flatten()
            }
            _ => None,
        };
        self.checkpoints
            .turn_diff(method, payload.as_ref(), context.as_ref())
            .await
    }
}
