//! Usage-limit recovery projection queries (`getLimitRecoveryCandidates` and
//! `getLimitRecoveryWakeAt` in `orchestration-v2/ProjectionStore.ts`).

use rusqlite::params;
use serde_json::{Map, Value};
use tern_server_store::Snapshot;
use tern_server_wire::time::iso;

use crate::shell::thread::{error_summary, failure};

/// `OrchestrationV2LimitRecovery` decoded from `thread.payload_json.limitRecovery`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LimitRecovery {
    pub request_id: Option<String>,
    pub run_id: String,
    pub reset_at: String,
    pub auto_resume: bool,
    pub snooze: Option<bool>,
}

impl LimitRecovery {
    /// Decodes a `limitRecovery` JSON object if it matches `OrchestrationV2LimitRecovery`.
    pub fn parse(value: &Value) -> Option<Self> {
        let obj = value.as_object()?;
        let run_id = obj.get("runId").and_then(Value::as_str)?.trim();
        if run_id.is_empty() {
            return None;
        }
        let reset_at = obj.get("resetAt").and_then(Value::as_str)?;
        let auto_resume = obj.get("autoResume").and_then(Value::as_bool)?;
        let request_id = match obj.get("requestId") {
            None | Some(Value::Null) => None,
            Some(Value::String(text)) => {
                let trimmed = text.trim();
                if trimmed.is_empty() {
                    return None;
                }
                Some(trimmed.to_owned())
            }
            Some(_) => return None,
        };
        let snooze = match obj.get("snooze") {
            None | Some(Value::Null) => None,
            Some(Value::Bool(flag)) => Some(*flag),
            Some(_) => return None,
        };
        Some(Self {
            request_id,
            run_id: run_id.to_owned(),
            reset_at: reset_at.to_owned(),
            auto_resume,
            snooze,
        })
    }
}

/// `ProjectionLimitRecoveryCandidate` returned by `getLimitRecoveryCandidates`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub id: String,
    pub last_error_class: String,
    pub usage_limit_reset_at: Option<String>,
    pub latest_run_id: String,
    pub latest_run_completed_at: Option<String>,
    pub updated_at: String,
    pub archived_at: Option<String>,
    pub settled_override: Option<String>,
    pub limit_recovery: Option<LimitRecovery>,
    pub snoozed_until: Option<String>,
}

const CANDIDATES_SQL: &str = "
SELECT t.payload_json, r.run_id, r.completed_at,
  item.payload_json AS failure_payload_json,
  (
    SELECT json_extract(session.payload_json, '$.lastError')
    -- Keep bindings outermost: one provider instance can hold every session.
    FROM orchestration_v2_projection_provider_session_bindings binding
    CROSS JOIN orchestration_v2_projection_provider_sessions session
      ON session.provider_session_id = binding.provider_session_id
    WHERE binding.thread_id = t.thread_id
      AND session.provider_instance_id = t.provider_instance_id
    ORDER BY session.updated_at DESC, session.provider_session_id DESC
    LIMIT 1
  ) AS last_error
FROM orchestration_v2_projection_threads t
INNER JOIN orchestration_v2_projection_runs r ON r.run_id = (
  SELECT latest.run_id FROM orchestration_v2_projection_runs latest
  WHERE latest.thread_id = t.thread_id
    AND latest.status <> 'queued'
    AND NOT (
      latest.status = 'cancelled'
      AND json_extract(latest.payload_json, '$.startedAt') IS NULL
    )
  -- latestExecutedRun: the run that ended last (runRanAfter).
  ORDER BY latest.completed_at IS NULL DESC, latest.completed_at DESC,
    latest.ordinal DESC, latest.run_id DESC
  LIMIT 1
) AND r.status = 'failed'
INNER JOIN orchestration_v2_projection_turn_items item ON item.turn_item_id = (
  SELECT error.turn_item_id FROM orchestration_v2_projection_turn_items error
  WHERE error.thread_id = t.thread_id AND error.run_id = r.run_id
    AND error.type = 'error' AND error.status = 'failed'
    AND error.node_id IS json_extract(r.payload_json, '$.rootNodeId')
  ORDER BY error.updated_at DESC, error.ordinal DESC, error.turn_item_id DESC
  LIMIT 1
)
WHERE t.deleted_at IS NULL
  -- The sweep runs every scheduler tick. Without this list the latest-run
  -- lookup above sorts every run of every thread, tens of milliseconds
  -- for one long thread; only threads with a usage-limit failure qualify.
  AND t.thread_id IN (
    SELECT failure.thread_id FROM orchestration_v2_projection_turn_items failure
    -- Spelled as in 099_BackgroundRecoveryIndexes so the partial index serves it.
    WHERE failure.type = 'error' AND failure.status = 'failed'
      AND CASE WHEN json_valid(failure.payload_json) THEN
        json_extract(failure.payload_json, '$.failure.class') = 'usage_limit'
        ELSE 0 END
  )
  AND t.archived_at IS NULL
  AND json_extract(t.payload_json, '$.settledOverride') IS NOT 'settled'
  AND json_valid(item.payload_json)
  AND json_extract(item.payload_json, '$.failure.class') = 'usage_limit'
  AND json_extract(item.payload_json, '$.failure.resetAt') IS NOT NULL
  AND julianday(json_extract(item.payload_json, '$.failure.resetAt')) > julianday(COALESCE(r.completed_at, json_extract(t.payload_json, '$.updatedAt')))
  AND (
    (
      json_extract(t.payload_json, '$.limitRecovery.runId') IS r.run_id
      AND json_extract(t.payload_json, '$.limitRecovery.resetAt') IS json_extract(item.payload_json, '$.failure.resetAt')
      AND json_extract(t.payload_json, '$.limitRecovery.autoResume') = 1
      AND julianday(json_extract(item.payload_json, '$.failure.resetAt')) <= julianday(?1)
      AND (
        json_extract(t.payload_json, '$.snoozedUntil') IS NULL
        OR julianday(json_extract(t.payload_json, '$.snoozedUntil')) <= julianday(?1)
      )
    )
    OR (
      (
        json_extract(t.payload_json, '$.limitRecovery.runId') IS NOT r.run_id
        OR json_extract(t.payload_json, '$.limitRecovery.resetAt') IS NOT json_extract(item.payload_json, '$.failure.resetAt')
      )
      AND (
        ?2
        OR (?3 AND julianday(json_extract(item.payload_json, '$.failure.resetAt')) > julianday(?1))
      )
      -- A subagent of a settled, archived or deleted parent is abandoned work.
      AND NOT EXISTS (
        SELECT 1 FROM orchestration_v2_projection_threads parent
        WHERE json_extract(t.payload_json, '$.lineage.relationshipToParent') = 'subagent'
          AND parent.thread_id = json_extract(t.payload_json, '$.lineage.parentThreadId')
          AND (
            json_extract(parent.payload_json, '$.settledOverride') = 'settled'
            OR json_extract(parent.payload_json, '$.archivedAt') IS NOT NULL
            OR parent.deleted_at IS NOT NULL
          )
      )
    )
  )
  AND NOT EXISTS (
    SELECT 1 FROM orchestration_v2_projection_runtime_requests request
    WHERE request.thread_id = t.thread_id AND request.status = 'pending'
  )
ORDER BY t.thread_id
";

const WAKE_AT_SQL: &str = "
SELECT
  MIN(CASE WHEN julianday(reset_at) > julianday(?1)
    THEN (julianday(reset_at) - 2440587.5) * 86400000 END) AS reset_ms,
  MIN(CASE WHEN julianday(snoozed_until) > julianday(?1)
    THEN (julianday(snoozed_until) - 2440587.5) * 86400000 END) AS snooze_ms
FROM (
  SELECT json_extract(payload_json, '$.limitRecovery.resetAt') AS reset_at,
    json_extract(payload_json, '$.snoozedUntil') AS snoozed_until
  FROM orchestration_v2_projection_threads
  WHERE deleted_at IS NULL
    AND json_extract(payload_json, '$.limitRecovery.autoResume') = 1
)
";

fn opt_str(map: &Map<String, Value>, key: &str) -> Option<String> {
    map.get(key).and_then(Value::as_str).map(str::to_owned)
}

/// `ProjectionStore.getLimitRecoveryCandidates`.
pub fn candidates(
    snapshot: &Snapshot<'_>,
    auto_resume: bool,
    snooze: bool,
    now_ms: i64,
) -> rusqlite::Result<Vec<Candidate>> {
    let now_iso = iso(now_ms);
    let mut statement = snapshot.prepare_cached(CANDIDATES_SQL)?;
    let mut rows = statement.query(params![now_iso, i64::from(auto_resume), i64::from(snooze)])?;
    let mut candidates = Vec::new();
    while let Some(row) = rows.next()? {
        let payload_json: String = row.get(0)?;
        let run_id: String = row.get(1)?;
        let completed_at: Option<String> = row.get(2)?;
        let failure_payload_json: String = row.get(3)?;
        let last_error: Option<String> = row.get(4)?;

        let Ok(Value::Object(thread)) = serde_json::from_str(&payload_json) else {
            continue;
        };
        let (Some(id), Some(updated_at)) = (opt_str(&thread, "id"), opt_str(&thread, "updatedAt"))
        else {
            continue;
        };
        let Ok(failure_item) = failure(&failure_payload_json) else {
            continue;
        };
        let [_last_error, class, _code, reset_at] =
            error_summary(failure_item.as_ref(), last_error.as_deref());
        if class.as_str() != Some("usage_limit") {
            continue;
        }
        let limit_recovery = match thread.get("limitRecovery") {
            None | Some(Value::Null) => None,
            Some(value) => match LimitRecovery::parse(value) {
                Some(parsed) => Some(parsed),
                None => continue,
            },
        };
        candidates.push(Candidate {
            id,
            last_error_class: "usage_limit".to_owned(),
            usage_limit_reset_at: reset_at.as_str().map(str::to_owned),
            latest_run_id: run_id,
            latest_run_completed_at: completed_at,
            updated_at,
            archived_at: opt_str(&thread, "archivedAt"),
            settled_override: opt_str(&thread, "settledOverride"),
            limit_recovery,
            snoozed_until: opt_str(&thread, "snoozedUntil"),
        });
    }
    Ok(candidates)
}

/// `ProjectionStore.getLimitRecoveryWakeAt`: earliest future reset/snooze wake timestamp in epoch ms.
pub fn wake_at(snapshot: &Snapshot<'_>, now_ms: i64) -> rusqlite::Result<Option<i64>> {
    let now_iso = iso(now_ms);
    let (reset_ms, snooze_ms): (Option<f64>, Option<f64>) =
        snapshot
            .prepare_cached(WAKE_AT_SQL)?
            .query_row(params![now_iso], |row| Ok((row.get(0)?, row.get(1)?)))?;
    let earliest = [reset_ms, snooze_ms].into_iter().flatten().reduce(f64::min);
    Ok(earliest.map(|ms| ms.round() as i64))
}

#[cfg(test)]
mod tests {
    use rusqlite::params;
    use serde_json::json;
    use tern_server_store::db::Database;

    use super::*;

    fn db() -> (tempfile::TempDir, Database) {
        let dir = tempfile::TempDir::new().expect("temp dir");
        let db = Database::open(dir.path()).expect("baseline db");
        (dir, db)
    }

    fn insert_thread(
        db: &Database,
        thread_id: &str,
        payload: &Value,
        deleted_at: Option<&str>,
        archived_at: Option<&str>,
    ) {
        let updated_at = payload["updatedAt"]
            .as_str()
            .unwrap_or("2026-01-01T00:00:00.000Z");
        db.write::<_, rusqlite::Error>(|tx| {
            tx.execute(
                "INSERT INTO orchestration_v2_projection_threads (
                   thread_id, project_id, title, default_provider, runtime_mode,
                   interaction_mode, created_at, updated_at, archived_at, deleted_at,
                   payload_json, provider_instance_id
                 ) VALUES (?1, 'proj-1', 'Thread', 'codex', 'full-access',
                   'default', '2026-01-01T00:00:00.000Z', ?2, ?3, ?4, ?5, 'pi-1')",
                params![
                    thread_id,
                    updated_at,
                    archived_at,
                    deleted_at,
                    payload.to_string()
                ],
            )?;
            Ok(())
        })
        .unwrap();
    }

    fn insert_run(
        db: &Database,
        run_id: &str,
        thread_id: &str,
        ordinal: i64,
        status: &str,
        completed_at: Option<&str>,
    ) {
        let payload = json!({
            "id": run_id,
            "threadId": thread_id,
            "rootNodeId": format!("node-{run_id}"),
            "status": status,
            "requestedAt": "2026-01-01T00:00:00.000Z",
            "startedAt": "2026-01-01T00:00:01.000Z",
            "completedAt": completed_at,
        });
        db.write::<_, rusqlite::Error>(|tx| {
            tx.execute(
                "INSERT INTO orchestration_v2_projection_runs (
                   run_id, thread_id, ordinal, provider, status, requested_at,
                   completed_at, payload_json, provider_instance_id
                 ) VALUES (?1, ?2, ?3, 'codex', ?4, '2026-01-01T00:00:00.000Z', ?5, ?6, 'pi-1')",
                params![
                    run_id,
                    thread_id,
                    ordinal,
                    status,
                    completed_at,
                    payload.to_string()
                ],
            )?;
            Ok(())
        })
        .unwrap();
    }

    fn insert_usage_limit_error(
        db: &Database,
        item_id: &str,
        thread_id: &str,
        run_id: &str,
        reset_at: &str,
    ) {
        let node_id = format!("node-{run_id}");
        let payload = json!({
            "id": item_id,
            "threadId": thread_id,
            "runId": run_id,
            "nodeId": node_id,
            "type": "error",
            "status": "failed",
            "failure": {
                "class": "usage_limit",
                "message": "hit usage limit",
                "code": "rate_limit_exceeded",
                "resetAt": reset_at,
            },
            "createdAt": "2026-01-01T00:01:00.000Z",
            "updatedAt": "2026-01-01T00:01:00.000Z",
        });
        db.write::<_, rusqlite::Error>(|tx| {
            tx.execute(
                "INSERT INTO orchestration_v2_projection_turn_items (
                   turn_item_id, thread_id, run_id, node_id, ordinal, type, status,
                   updated_at, payload_json
                 ) VALUES (?1, ?2, ?3, ?4, 1, 'error', 'failed', '2026-01-01T00:01:00.000Z', ?5)",
                params![item_id, thread_id, run_id, node_id, payload.to_string()],
            )?;
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn candidates_match_unarmed_and_due_armed_threads_and_wake_at_reads_earliest() {
        let (_dir, db) = db();
        let reset_future = "2026-01-01T02:00:00.000Z";
        let reset_past = "2026-01-01T00:30:00.000Z";
        let now_ms = tern_server_wire::time::parse_millis("2026-01-01T01:00:00.000Z").unwrap();

        // Thread 1: due armed recovery.
        insert_thread(
            &db,
            "t-due",
            &json!({
                "id": "t-due",
                "updatedAt": "2026-01-01T00:10:00.000Z",
                "limitRecovery": {
                    "requestId": "req-1",
                    "runId": "run-1",
                    "resetAt": reset_past,
                    "autoResume": true,
                }
            }),
            None,
            None,
        );
        insert_run(
            &db,
            "run-1",
            "t-due",
            1,
            "failed",
            Some("2026-01-01T00:05:00.000Z"),
        );
        insert_usage_limit_error(&db, "item-1", "t-due", "run-1", reset_past);

        // Thread 2: unarmed thread with future reset.
        insert_thread(
            &db,
            "t-unarmed",
            &json!({
                "id": "t-unarmed",
                "updatedAt": "2026-01-01T00:10:00.000Z",
            }),
            None,
            None,
        );
        insert_run(
            &db,
            "run-2",
            "t-unarmed",
            1,
            "failed",
            Some("2026-01-01T00:05:00.000Z"),
        );
        insert_usage_limit_error(&db, "item-2", "t-unarmed", "run-2", reset_future);

        // Thread 3: armed for future reset, not due yet, contributes to wake_at.
        insert_thread(
            &db,
            "t-armed-future",
            &json!({
                "id": "t-armed-future",
                "updatedAt": "2026-01-01T00:10:00.000Z",
                "limitRecovery": {
                    "runId": "run-3",
                    "resetAt": "2026-01-01T01:30:00.000Z",
                    "autoResume": true,
                }
            }),
            None,
            None,
        );
        insert_run(
            &db,
            "run-3",
            "t-armed-future",
            1,
            "failed",
            Some("2026-01-01T00:05:00.000Z"),
        );
        insert_usage_limit_error(
            &db,
            "item-3",
            "t-armed-future",
            "run-3",
            "2026-01-01T01:30:00.000Z",
        );

        let found_due_only = db
            .snapshot(|tx| candidates(&Snapshot::owned(tx), false, false, now_ms))
            .unwrap();
        assert_eq!(
            found_due_only
                .iter()
                .map(|c| c.id.as_str())
                .collect::<Vec<_>>(),
            vec!["t-due"]
        );

        let found_with_arming = db
            .snapshot(|tx| candidates(&Snapshot::owned(tx), true, false, now_ms))
            .unwrap();
        assert_eq!(
            found_with_arming
                .iter()
                .map(|c| c.id.as_str())
                .collect::<Vec<_>>(),
            vec!["t-due", "t-unarmed"]
        );

        let wake = db
            .snapshot(|tx| wake_at(&Snapshot::owned(tx), now_ms))
            .unwrap();
        assert_eq!(
            wake,
            tern_server_wire::time::parse_millis("2026-01-01T01:30:00.000Z")
        );
    }
}
