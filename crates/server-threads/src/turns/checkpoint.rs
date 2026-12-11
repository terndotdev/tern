//! The `checkpoint.capture` effect (`CheckpointCaptureService.ts`). `tern-server-vcs`'s
//! [`Checkpoints`](crate::vcs::checkpoints::Checkpoints) snapshots the folder into the
//! checkpoint's ref and lists the files the run changed, and this writes the records it returns.
//!
//! Each tracked Git folder the thread reaches, and each submodule, has a scope of its own under
//! the thread's (`repositoryScopes`). `Checkpoints` captures those beside the thread's folder and
//! returns only the ones a run changed, each with its baseline unless one is recorded and with its
//! scope when the record is new or the folder was renamed. Their records come first, then the
//! thread's own, so a client that takes the latest ordinal-0 baseline gets the thread's.
//!
//! A run's checkpoint gets the scope ordinal of its run. Before it, the baseline it compares
//! against (the previous ordinal) and the thread's start (ordinal 0) are recorded again unless a
//! kept one is there: `ready`, or `missing` or `error` for a run. A baseline carries no run, the
//! run's root node and the run's request time. Then come the checkpoint's turn item and the run
//! pointing at its checkpoint, all as one command with its receipt.

use std::sync::Arc;

use jiff::Timestamp;
use rusqlite::{OptionalExtension, Transaction};
use serde_json::{Map, Value, json};

use super::ids;
use super::schemas::ordered;
use crate::threads::decide::{Event, Plan};
use crate::threads::thread::iso;
use crate::vcs::checkpoints::{
    CaptureInput, CapturedCheckpoints, Checkpoints,
    folders::{ThreadRef, ThreadStores},
};

fn payload(
    transaction: &Transaction<'_>,
    table: &str,
    key: &str,
    id: &str,
) -> rusqlite::Result<Option<Map<String, Value>>> {
    let stored: Option<String> = transaction
        .prepare_cached(&format!(
            "SELECT payload_json FROM orchestration_v2_projection_{table} WHERE {key} = ?1"
        ))?
        .query_row([id], |row| row.get(0))
        .optional()?;
    Ok(stored.and_then(|stored| serde_json::from_str(&stored).ok()))
}

fn text<'a>(payload: &'a Map<String, Value>, key: &str) -> &'a str {
    payload.get(key).and_then(Value::as_str).unwrap_or_default()
}

/// What `Checkpoints::capture` needs to snapshot the run's folders (`getCheckpointCaptureContext`).
fn target(
    transaction: &Transaction<'_>,
    thread_id: &str,
    run_id: &str,
    scope_id: &str,
    captured_at: Value,
) -> rusqlite::Result<Option<CaptureInput>> {
    let Some(thread) = payload(transaction, "threads", "thread_id", thread_id)? else {
        return Ok(None);
    };
    let Some(run) = payload(transaction, "runs", "run_id", run_id)? else {
        return Ok(None);
    };
    let Some(scope) = payload(transaction, "checkpoint_scopes", "scope_id", scope_id)? else {
        return Ok(None);
    };
    let ordinal = run["ordinal"].as_i64().unwrap_or_default();
    let preserved: Vec<i64> = transaction
        .prepare_cached(
            "SELECT ordinal_within_scope FROM orchestration_v2_projection_checkpoints \
             WHERE scope_id = ?1 AND ordinal_within_scope IN (0, ?2) \
               AND (status = 'ready' OR (status IN ('missing', 'error') AND run_id IS NOT NULL))",
        )?
        .query_map(rusqlite::params![scope_id, (ordinal - 1).max(0)], |row| {
            row.get(0)
        })?
        .collect::<rusqlite::Result<_>>()?;
    let repository_scopes: Vec<Map<String, Value>> = transaction
        .prepare_cached(
            "SELECT payload_json FROM orchestration_v2_projection_checkpoint_scopes \
             WHERE thread_id = ?1 AND kind = 'manual' ORDER BY scope_id ASC",
        )?
        .query_map([thread_id], |row| row.get::<_, String>(0))?
        .filter_map(|stored| match stored {
            Ok(stored) => serde_json::from_str::<Map<String, Value>>(&stored)
                .ok()
                .map(Ok),
            Err(error) => Some(Err(error)),
        })
        .collect::<rusqlite::Result<_>>()?;
    let with_baseline: Vec<String> = transaction
        .prepare_cached(
            "SELECT scope_id FROM orchestration_v2_projection_checkpoints \
             WHERE thread_id = ?1 AND ordinal_within_scope = ?2 \
               AND scope_id IN (SELECT scope_id FROM orchestration_v2_projection_checkpoint_scopes \
                 WHERE thread_id = ?1 AND kind = 'manual') \
               AND (status = 'ready' OR (status IN ('missing', 'error') AND run_id IS NOT NULL))",
        )?
        .query_map(rusqlite::params![thread_id, (ordinal - 1).max(0)], |row| {
            row.get(0)
        })?
        .collect::<rusqlite::Result<_>>()?;
    let side_chat = thread
        .get("lineage")
        .is_some_and(|lineage| lineage["sideChat"] == true);
    let stores = super::stores::for_thread(
        transaction,
        text(&thread, "projectId"),
        thread.get("worktreePath").and_then(Value::as_str),
        side_chat,
    )?;
    Ok(Some(CaptureInput {
        scope,
        run_id: run_id.to_owned(),
        node_id: text(&run, "rootNodeId").to_owned(),
        ordinal,
        requested_at: run["requestedAt"].clone(),
        captured_at,
        preserved,
        repository_scopes,
        repository_scopes_with_baseline: with_baseline,
        thread: ThreadRef::from_value(&stores["thread"]),
        stores: ThreadStores::from_value(&stores["stores"]),
        force_missing: side_chat,
    }))
}

/// The capture's command and events, or `None` when the run or its records are gone.
fn plan(
    transaction: &Transaction<'_>,
    thread_id: &str,
    run_id: &str,
    scope_id: &str,
    now: i64,
    captured: CapturedCheckpoints,
) -> rusqlite::Result<Option<Plan>> {
    let Some(run) = payload(transaction, "runs", "run_id", run_id)? else {
        return Ok(None);
    };
    let Some(root) = payload(transaction, "nodes", "node_id", text(&run, "rootNodeId"))? else {
        return Ok(None);
    };
    let Some(provider_thread) = payload(
        transaction,
        "provider_threads",
        "provider_thread_id",
        text(&run, "providerThreadId"),
    )?
    else {
        return Ok(None);
    };
    let captured_at = iso(now);
    let ordinal = run["ordinal"].as_i64().unwrap_or_default();
    let driver = text(&provider_thread, "driver").to_owned();
    let instance = run
        .get("providerInstanceId")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let root_id = text(&root, "id").to_owned();
    let event = |kind: &'static str, run: Option<&str>, driver: Option<&str>, payload| Event {
        kind,
        thread_id: thread_id.to_owned(),
        run_id: run.map(str::to_owned),
        node_id: Some(root_id.clone()),
        driver: driver.map(str::to_owned),
        provider_instance_id: instance.clone(),
        occurred_at: captured_at.clone(),
        payload,
        ..Event::default()
    };
    let mut events = Vec::new();
    let checkpoint_id = ids::checkpoint(scope_id, ordinal);
    for repository in captured.repositories {
        if let Some(scope) = repository.scope {
            events.push(event("checkpoint-scope.created", Some(run_id), None, scope));
        }
        for checkpoint in repository
            .baseline
            .into_iter()
            .chain([repository.checkpoint])
        {
            let run = checkpoint
                .get("runId")
                .and_then(Value::as_str)
                .map(str::to_owned);
            events.push(event(
                "checkpoint.captured",
                run.as_deref(),
                Some(&driver),
                checkpoint,
            ));
        }
    }
    for payload in [captured.thread_start, captured.baseline]
        .into_iter()
        .flatten()
    {
        events.push(event("checkpoint.captured", None, Some(&driver), payload));
    }
    let own = captured.checkpoint;
    let files = own.get("files").cloned().unwrap_or_else(|| json!([]));
    events.push(event(
        "checkpoint.captured",
        Some(run_id),
        Some(&driver),
        own,
    ));
    events.push(event(
        "turn-item.updated",
        Some(run_id),
        Some(&driver),
        ordered(&[
            ("id", json!(ids::checkpoint_item(&driver, &checkpoint_id))),
            ("threadId", json!(thread_id)),
            ("runId", json!(run_id)),
            ("nodeId", json!(root_id)),
            ("providerThreadId", run["providerThreadId"].clone()),
            (
                "providerTurnId",
                root.get("providerTurnId").cloned().unwrap_or(Value::Null),
            ),
            ("nativeItemRef", Value::Null),
            ("parentItemId", Value::Null),
            // `normalizeEvents` gives it its place in the run's range.
            ("ordinal", json!(0)),
            ("status", json!("completed")),
            ("title", Value::Null),
            ("startedAt", json!(captured_at)),
            ("completedAt", json!(captured_at)),
            ("updatedAt", json!(captured_at)),
            ("type", json!("checkpoint")),
            ("checkpointId", json!(checkpoint_id)),
            ("scopeId", json!(scope_id)),
            ("files", files),
        ]),
    ));
    let mut pointed = run.clone();
    pointed.shift_remove("delegatedCompletion");
    pointed.insert("checkpointId".into(), json!(checkpoint_id));
    events.push(event("run.updated", Some(run_id), None, pointed));
    Ok(Some(Plan {
        events,
        ..Plan::default()
    }))
}

/// Captures the run's checkpoint, once: a second capture finds the receipt and writes nothing.
pub fn capture(
    db: &crate::db::Database,
    checkpoints: &Arc<Checkpoints>,
    thread_id: &str,
    run_id: &str,
    scope_id: &str,
) -> Result<(), String> {
    let command_id = format!("command:effect:checkpoint.capture:{run_id}");
    let now = Timestamp::now().as_millisecond();
    let target = db
        .read(|transaction| target(transaction, thread_id, run_id, scope_id, json!(iso(now))))
        .map_err(|error| error.to_string())?;
    let Some(target) = target else {
        return Ok(());
    };
    let captured = tokio::runtime::Handle::current().block_on(checkpoints.capture(target))?;
    db.write(|transaction| {
        let Some(plan) = plan(transaction, thread_id, run_id, scope_id, now, captured)? else {
            return Ok(());
        };
        crate::threads::commit(
            transaction,
            &command_id,
            thread_id,
            "checkpoint.capture",
            &plan,
        )?;
        Ok(())
    })
    .map_err(|error: rusqlite::Error| error.to_string())
}
