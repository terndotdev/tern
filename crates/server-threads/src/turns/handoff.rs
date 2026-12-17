//! Moving a turn to a fresh native session with the kept conversation handed over
//! (`ProviderTurnStartService`: the resume decision, `prepareRecoveryHandoff`, `recoveryRecords`,
//! and `startWithHandoffs`' delivery), when a provider cannot truncate its conversation after a
//! rewind kept turns (`rollback::native_session_misses_kept_turns`) or when resuming an existing
//! native session fails (`resume_failed`).
//!
//! The start marks the old native thread broken, asks the session for a fresh one
//! (`ensureThread` with `forceNewNativeThread`), and records a `full_thread_summary` handoff of
//! the kept history with its transfer and a "Recovered context" item at the run's start. Before
//! the turn starts, [`super::handoff_budget::deliver_context_handoffs`] fits the handoff into the
//! turn's budget and the prompt carries it ahead of the user's text (`withInlineContext`); the
//! handoff is recorded `pending` on the native thread, then `inline` once the provider accepted
//! the turn.

use std::sync::Arc;

use jiff::Timestamp;
use rusqlite::{OptionalExtension, Transaction};
use serde_json::{Map, Value, json};

use super::batch::Batch;
use super::handoff_budget::{self, PrepareInput};
use super::schemas::ordered;
use super::start::{NotStarted, run_current, write_events};
use super::write::{self, Domain, Writer};
use super::{Session, Turns};
use crate::threads::thread::iso;

type Record = Map<String, Value>;

fn text<'a>(record: &'a Record, key: &str) -> Option<&'a str> {
    record.get(key).and_then(Value::as_str)
}

fn records(
    transaction: &Transaction<'_>,
    sql: &str,
    params: impl rusqlite::Params,
) -> rusqlite::Result<Vec<Record>> {
    Ok(transaction
        .prepare_cached(sql)?
        .query_map(params, |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .filter_map(|text| serde_json::from_str(&text).ok())
        .collect())
}

/// What the starting run carries over to its fresh session.
pub(super) struct Recovery {
    pub item: Record,
}

/// Why the turn is moving to a fresh native session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RecoveryReason {
    NativeSessionLacksKeptTurns,
    ResumeFailed {
        /// The session was just opened without `initialNativeThreadId` because the stored
        /// provider thread was already marked `"error"`, so its active native session is already
        /// fresh and needs no forced replacement.
        opens_fresh_session: bool,
    },
}

impl RecoveryReason {
    fn as_str(self) -> &'static str {
        match self {
            Self::NativeSessionLacksKeptTurns => "native_session_lacks_kept_turns",
            Self::ResumeFailed { .. } => "resume_failed",
        }
    }

    fn force_new_native_thread(self) -> bool {
        match self {
            Self::NativeSessionLacksKeptTurns => true,
            Self::ResumeFailed {
                opens_fresh_session,
            } => !opens_fresh_session,
        }
    }
}

/// What the recovery reads: the thread's runs, its context boundary and the kept history from
/// the boundary to `run_ordinal` (`getTurnStartHistory`, less rolled back runs). Own mode refuses
/// forked threads, so nothing is inherited.
fn history(
    transaction: &Transaction<'_>,
    thread_id: &str,
    run_ordinal: i64,
) -> rusqlite::Result<(Vec<Record>, i64, Vec<Record>)> {
    let boundary = super::boundary::ordinal_of(transaction, thread_id)?;
    let runs = records(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_runs WHERE thread_id = ?1 \
         ORDER BY ordinal ASC",
        [thread_id],
    )?;
    let items = records(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_turn_items WHERE thread_id = ?1 \
           AND type IN ('user_message','assistant_message','command_execution','error', \
             'run_interrupt_result','file_change','proposed_plan') \
         ORDER BY ordinal ASC, turn_item_id ASC",
        [thread_id],
    )?
    .into_iter()
    .filter(|item| match text(item, "runId") {
        None => boundary == 0,
        Some(run_id) => runs.iter().any(|run| {
            text(run, "id") == Some(run_id)
                && run["ordinal"].as_i64().unwrap_or(0) >= boundary
                && run["ordinal"].as_i64().unwrap_or(0) < run_ordinal
                && text(run, "status") != Some("rolled_back")
        }),
    })
    .collect();
    Ok((runs, boundary, items))
}

impl Turns {
    /// The resume decision's fallback: a fresh native thread for the run and the records of the
    /// handoff it starts with. `Ok(None)` when the run is no longer starting.
    pub(super) async fn recover_context(
        self: &Arc<Self>,
        session: &Arc<Session>,
        context: &super::start::Context,
        model_selection: &Value,
        runtime_policy: &Value,
        reason: RecoveryReason,
    ) -> Result<Option<(Record, Recovery)>, NotStarted> {
        let thread_id = text(&context.thread, "id").unwrap_or_default().to_owned();
        let run_id = text(&context.run, "id").unwrap_or_default().to_owned();
        let attempt_id = text(&context.attempt, "id").unwrap_or_default().to_owned();
        let run_ordinal = context.run["ordinal"].as_i64().unwrap_or(0);
        let run_instance = context.run["providerInstanceId"].clone();
        let provider_thread = &context.provider_thread;
        tracing::warn!(
            thread = thread_id,
            run = run_id,
            reason = reason.as_str(),
            "recovering provider context in a fresh native session"
        );
        // Until a replacement starts, a retry must not resume the abandoned native session.
        if text(provider_thread, "status") != Some("error") {
            let now = iso(Timestamp::now().as_millisecond());
            let mut broken = provider_thread.clone();
            broken.insert("status".into(), json!("error"));
            broken.insert("updatedAt".into(), json!(now));
            let mut events = [Domain {
                kind: "provider-thread.updated",
                thread_id: thread_id.clone(),
                driver: Some(session.driver.clone()),
                provider_instance_id: text(provider_thread, "providerInstanceId")
                    .map(str::to_owned),
                occurred_at: now,
                payload: broken,
                ..Domain::default()
            }];
            if !self.write_if_starting(&thread_id, &run_id, &attempt_id, &mut events)? {
                return Ok(None);
            }
        } else {
            let still_starting = self
                .db
                .read(|transaction| {
                    run_current(transaction, &thread_id, &run_id, &attempt_id, "starting")
                })
                .map_err(|error| error.to_string())?;
            if !still_starting {
                return Ok(None);
            }
        }
        session
            .loaded
            .lock()
            .map_err(|_| "The loaded provider thread registry is poisoned. Restart the server before retrying.".to_owned())?
            .remove(&thread_id);
        let mut existing = provider_thread.clone();
        existing.insert("nativeThreadRef".into(), Value::Null);
        let mut input = json!({
            "threadId": thread_id,
            "title": context.thread["title"],
            "modelSelection": model_selection,
            "runtimePolicy": runtime_policy,
            "providerSessionId": session.id,
            "existingProviderThread": existing,
        });
        if reason.force_new_native_thread() {
            input["forceNewNativeThread"] = json!(true);
        }
        if input["title"].is_null()
            && let Some(input) = input.as_object_mut()
        {
            input.shift_remove("title");
        }
        let replacement = session
            .runtime
            .run(tern_server_provider::Operation::EnsureThread, input)
            .await
            .map_err(|error| NotStarted::of("start a fresh provider thread", &error))?
            .as_object()
            .cloned()
            .unwrap_or_default();
        let native = |thread: &Record| {
            let reference = thread.get("nativeThreadRef")?;
            let native_id = reference.get("nativeId")?.as_str()?;
            let driver = reference
                .get("driver")
                .and_then(Value::as_str)
                .unwrap_or_default();
            Some((driver.to_owned(), native_id.to_owned()))
        };
        if native(&replacement).is_some() && native(&replacement) == native(provider_thread) {
            return Err("the provider returned its existing session when asked for a fresh one, so the conversation context could not be moved to a new session".to_owned().into());
        }

        // `prepareRecoveryHandoff`.
        let db = self.db.clone();
        let read_thread = thread_id.clone();
        let (runs, boundary, items) = tokio::task::spawn_blocking(move || {
            db.read(|transaction| history(transaction, &read_thread, run_ordinal))
        })
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error: rusqlite::Error| error.to_string())?;
        let from = boundary.max(1);
        let created_at = iso(Timestamp::now().as_millisecond());
        let provider_thread_id = text(provider_thread, "id").unwrap_or_default().to_owned();
        let from_instance = provider_thread["providerInstanceId"].clone();
        let run_values: Vec<Value> = runs.iter().cloned().map(Value::Object).collect();
        let item_values: Vec<Value> = items.into_iter().map(Value::Object).collect();
        let prepared = handoff_budget::prepare_provider_handoff(PrepareInput {
            thread_id: &thread_id,
            source_thread_id: None,
            target_run_id: &run_id,
            transfer_type: Some("provider_resume_fallback"),
            transfer_id: None,
            from_provider_thread_ids: vec![provider_thread_id.clone()],
            to_provider_thread_id: &provider_thread_id,
            from_provider_instance_id: from_instance.as_str().unwrap_or_default(),
            to_provider_instance_id: run_instance.as_str().unwrap_or_default(),
            covered_from: from,
            covered_to: (run_ordinal - 1).max(from),
            strategy: "full_thread_summary",
            runs: &run_values,
            items: &item_values,
            created_at: &created_at,
        });
        let handoff = prepared.handoff;
        let transfer_id = prepared.transfer_id;

        // `recoveryRecords`.
        let previous = runs.iter().rfind(|run| {
            text(run, "providerThreadId") == Some(&provider_thread_id)
                && run["ordinal"].as_i64().unwrap_or(0) < run_ordinal
                && !run.get("startedAt").is_none_or(Value::is_null)
        });
        let item_id = super::ids::run_signal_item(&run_id, "resume-fallback-handoff");
        let item = ordered(&[
            ("id", json!(item_id)),
            ("threadId", json!(thread_id)),
            ("runId", json!(run_id)),
            ("nodeId", context.root_node["id"].clone()),
            ("providerThreadId", json!(provider_thread_id)),
            ("providerTurnId", Value::Null),
            ("nativeItemRef", Value::Null),
            ("parentItemId", Value::Null),
            ("ordinal", Value::Null),
            ("status", json!("completed")),
            ("title", json!("Recovered context")),
            ("startedAt", json!(created_at)),
            ("completedAt", json!(created_at)),
            ("updatedAt", json!(created_at)),
            ("type", json!("handoff")),
            ("contextHandoffId", handoff["id"].clone()),
            (
                "fromProviderThreadIds",
                handoff["fromProviderThreadIds"].clone(),
            ),
            ("toProviderThreadId", handoff["toProviderThreadId"].clone()),
            ("fromProviderInstanceIds", json!([from_instance])),
            ("toProviderInstanceId", run_instance.clone()),
            (
                "fromModelSelections",
                json!(
                    previous
                        .map(|run| run["modelSelection"].clone())
                        .into_iter()
                        .collect::<Vec<_>>()
                ),
            ),
            ("toModel", context.run["modelSelection"]["model"].clone()),
            ("strategy", handoff["strategy"].clone()),
            ("summary", handoff["summaryText"].clone()),
        ]);
        let transfer = ordered(&[
            ("id", transfer_id),
            ("type", json!("provider_handoff")),
            ("sourceThreadId", json!(thread_id)),
            ("targetThreadId", json!(thread_id)),
            ("sourcePoint", json!({ "threadId": thread_id })),
            ("basePoint", Value::Null),
            ("sourceProviderInstanceId", from_instance.clone()),
            ("targetProviderInstanceId", run_instance.clone()),
            ("targetRunId", json!(run_id)),
            ("status", json!("resolved_portable")),
            (
                "resolution",
                json!({ "strategy": "portable_context", "contextHandoffId": handoff["id"] }),
            ),
            ("createdBy", json!("system")),
            ("error", Value::Null),
            ("createdAt", json!(created_at)),
            ("updatedAt", json!(created_at)),
            ("consumedAt", Value::Null),
        ]);
        let event = |kind: &'static str, payload: Record| Domain {
            kind,
            thread_id: thread_id.clone(),
            run_id: Some(run_id.clone()),
            provider_instance_id: run_instance.as_str().map(str::to_owned),
            occurred_at: created_at.clone(),
            payload,
            ..Domain::default()
        };
        let mut events = [
            event(
                "context-handoff.updated",
                handoff.as_object().cloned().unwrap_or_default(),
            ),
            event("context-transfer.updated", transfer),
        ];
        // The summary takes the run's first slot, ahead of its message.
        let db = self.db.clone();
        let (position_thread, position_item) = (thread_id.clone(), item_id.clone());
        let ordinal = tokio::task::spawn_blocking(move || {
            db.write(|transaction| {
                write::allocate_run_start(
                    transaction,
                    &position_thread,
                    &position_item,
                    run_ordinal,
                )
            })
        })
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error: rusqlite::Error| error.to_string())?;
        let mut item = item;
        item.insert("ordinal".into(), json!(ordinal));
        if !self.write_if_starting(&thread_id, &run_id, &attempt_id, &mut events)? {
            return Ok(None);
        }
        Ok(Some((replacement, Recovery { item })))
    }

    /// `writeIfRunCurrent` while the run is starting.
    pub(super) fn write_if_starting(
        &self,
        thread_id: &str,
        run_id: &str,
        attempt_id: &str,
        events: &mut [Domain],
    ) -> Result<bool, String> {
        let writers = vec![Writer::default(); events.len()];
        self.db
            .write(|transaction| {
                if !run_current(transaction, thread_id, run_id, attempt_id, "starting")? {
                    return Ok(false);
                }
                let mut batch = Batch::default();
                write_events(transaction, &mut batch, events, &writers)?;
                batch.finish(transaction)?;
                Ok(true)
            })
            .map_err(|error: rusqlite::Error| error.to_string())
    }

    /// Writes handoff records as `persistHandoff` does, each at the time it is written.
    pub(super) fn persist_handoffs(&self, thread_id: &str, run: &Record, handoffs: &[Value]) {
        if handoffs.is_empty() {
            return;
        }
        let written = self.db.write(|transaction| {
            let mut batch = Batch::default();
            for handoff in handoffs {
                let updated_at = iso(Timestamp::now().as_millisecond());
                let mut payload = handoff.as_object().cloned().unwrap_or_default();
                payload.insert("updatedAt".into(), json!(updated_at));
                let mut events = [Domain {
                    kind: "context-handoff.updated",
                    thread_id: thread_id.to_owned(),
                    run_id: text(run, "id").map(str::to_owned),
                    provider_instance_id: text(run, "providerInstanceId").map(str::to_owned),
                    occurred_at: updated_at,
                    payload,
                    ..Domain::default()
                }];
                write_events(transaction, &mut batch, &mut events, &[Writer::default()])?;
            }
            batch.finish(transaction)
        });
        if let Err(error) = written {
            tracing::warn!(%error, "a context handoff's delivery was not recorded");
        }
    }
}

/// `isPendingForRun`: a ready handoff for the run, or, on the run's provider thread (on any with
/// `any_provider_thread`), one whose run ended before taking it or ran a slash command.
fn pending_for_run(
    transaction: &Transaction<'_>,
    thread_id: &str,
    handoff: &Record,
    run: &Record,
    any_provider_thread: bool,
) -> rusqlite::Result<bool> {
    if text(handoff, "status") != Some("ready") {
        return Ok(false);
    }
    let target = text(handoff, "targetRunId");
    if target == text(run, "id") {
        return Ok(true);
    }
    let Some(target) = target else {
        return Ok(false);
    };
    if !any_provider_thread && text(handoff, "toProviderThreadId") != text(run, "providerThreadId")
    {
        return Ok(false);
    }
    let source: Option<(String, Option<String>)> = transaction
        .prepare_cached(
            "SELECT run.status, json_extract(message.payload_json, '$.text') \
             FROM orchestration_v2_projection_runs AS run \
             LEFT JOIN orchestration_v2_projection_messages AS message \
               ON message.thread_id = run.thread_id AND message.role = 'user' \
              AND message.message_id = \
                json_extract(run.payload_json, '$.userMessageId') \
             WHERE run.thread_id = ?1 AND run.run_id = ?2",
        )?
        .query_row([thread_id, target], |row| Ok((row.get(0)?, row.get(1)?)))
        .optional()?;
    let (status, source_text) = source.unzip();
    // Slash command turns defer history to the next turn.
    let deferred = status.as_deref() == Some("completed")
        && !handoff.contains_key("delivery")
        && source_text
            .flatten()
            .is_some_and(|text| super::commands::is_slash_command_message(&text));
    let ended = matches!(
        status.as_deref(),
        Some("failed" | "interrupted" | "cancelled")
    );
    let settled = matches!(
        handoff
            .get("delivery")
            .and_then(|delivery| delivery["status"].as_str()),
        Some("injected" | "inline")
    );
    let from: Vec<&str> = handoff
        .get("fromProviderThreadIds")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let mut sources_kept = !from.is_empty();
    for id in &from {
        sources_kept &= transaction
            .prepare_cached(
                "SELECT EXISTS (SELECT 1 FROM \
                 orchestration_v2_projection_provider_threads \
                 WHERE thread_id = ?1 AND provider_thread_id = ?2)",
            )?
            .query_row([thread_id, id], |row| row.get::<_, bool>(0))?;
    }
    Ok((ended && !(settled && sources_kept)) || deferred)
}

fn side_chat_thread(transaction: &Transaction<'_>, thread_id: &str) -> rusqlite::Result<bool> {
    Ok(crate::threads::thread::read(transaction, thread_id)?
        .and_then(Result::ok)
        .is_some_and(|thread| super::side_chat::is_side_chat(&thread.0)))
}

/// The side chat's context a starting run carries (`carriedSideChatHandoffs`): carried forward
/// until a provider turn accepts it, also after a provider switch. Empty for any other thread.
pub(super) fn side_chat_pending(
    transaction: &Transaction<'_>,
    thread_id: &str,
    run: &Record,
) -> rusqlite::Result<Vec<Record>> {
    if !side_chat_thread(transaction, thread_id)? {
        return Ok(Vec::new());
    }
    let mut carried = Vec::new();
    for handoff in records(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_context_handoffs \
         WHERE thread_id = ?1 ORDER BY rowid ASC",
        [thread_id],
    )? {
        if super::side_chat::is_context_handoff(&handoff)
            && !handoff.contains_key("delivery")
            && pending_for_run(transaction, thread_id, &handoff, run, true)?
        {
            carried.push(handoff);
        }
    }
    Ok(carried)
}

/// The handoffs a starting run delivers (`isPendingForRun`): ready ones for the run, and ones for
/// its provider thread whose run ended before taking them or ran a slash command, less a side
/// chat's context, which rides ahead of the prompt instead (`side_chat_pending`). With them, the
/// items earlier deliveries already gave the native thread (`deliveredItemIds`).
pub(super) fn pending(
    transaction: &Transaction<'_>,
    thread_id: &str,
    run: &Record,
    provider_thread: &Record,
) -> rusqlite::Result<(Vec<Value>, Vec<Value>)> {
    let handoffs = records(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_context_handoffs \
         WHERE thread_id = ?1 ORDER BY rowid ASC",
        [thread_id],
    )?;
    let side_chat = side_chat_thread(transaction, thread_id)?;
    let mut pending = Vec::new();
    for handoff in &handoffs {
        if side_chat && super::side_chat::is_context_handoff(handoff) {
            continue;
        }
        if pending_for_run(transaction, thread_id, handoff, run, false)? {
            pending.push(Value::Object(handoff.clone()));
        }
    }
    let native_id = provider_thread
        .get("nativeThreadRef")
        .and_then(|reference| reference["nativeId"].as_str());
    let delivered = handoffs
        .iter()
        .filter(|handoff| {
            let delivery = handoff.get("delivery");
            text(handoff, "toProviderThreadId") == text(provider_thread, "id")
                && delivery
                    .and_then(|delivery| delivery["nativeThreadId"].as_str())
                    .is_some_and(|id| Some(id) == native_id)
                && delivery.and_then(|delivery| delivery["status"].as_str()) != Some("pending")
        })
        .flat_map(|handoff| {
            handoff["delivery"]["itemIds"]
                .as_array()
                .cloned()
                .unwrap_or_default()
        })
        .collect();
    Ok((pending, delivered))
}

/// `withInlineContext`.
pub(super) fn with_inline_context(context: &str, user_text: &str) -> String {
    if context.is_empty() {
        user_text.to_owned()
    } else {
        format!("{context}\n\nUser message:\n{user_text}")
    }
}

/// What a run hands its provider thread of earlier runs that never reached it
/// (`prepareRetryHandoff`): the items of runs that failed, were interrupted, or were cancelled
/// with their prompt dropped, before the provider took them, less what handoffs already gave the
/// native thread; and the images of their prompts after the last one the provider took.
pub(super) struct Missed {
    pub items: Vec<Value>,
    pub from: i64,
    pub to: i64,
    pub runs: Vec<Value>,
    pub attachments: Vec<Value>,
}

pub(super) fn missed(
    transaction: &Transaction<'_>,
    thread_id: &str,
    run: &Record,
    provider_thread: &Record,
    native_id: Option<&str>,
) -> rusqlite::Result<Option<Missed>> {
    let provider_thread_id = text(provider_thread, "id");
    let ordinal = run["ordinal"].as_i64().unwrap_or(0);
    let mut delivered = std::collections::HashSet::new();
    let mut dropped = std::collections::HashSet::new();
    for turn in records(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_provider_turns WHERE thread_id = ?1",
        [thread_id],
    )? {
        let Some(attempt) = text(&turn, "runAttemptId") else {
            continue;
        };
        if turn.get("promptDropped") == Some(&Value::Bool(true)) {
            dropped.insert(attempt.to_owned());
        } else {
            delivered.insert(attempt.to_owned());
        }
    }
    let runs = records(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_runs WHERE thread_id = ?1 \
         ORDER BY ordinal ASC",
        [thread_id],
    )?;
    let missed_runs: Vec<&Record> = runs
        .iter()
        .filter(|source| {
            let attempt = text(source, "activeAttemptId").unwrap_or_default();
            source["ordinal"].as_i64().unwrap_or(0) < ordinal
                && text(source, "providerThreadId") == provider_thread_id
                && (matches!(text(source, "status"), Some("failed" | "interrupted"))
                    || (text(source, "status") == Some("cancelled") && dropped.contains(attempt)))
                && !delivered.contains(attempt)
        })
        .collect();
    if missed_runs.is_empty() {
        return Ok(None);
    }
    let missed_ids: Vec<&str> = missed_runs
        .iter()
        .filter_map(|source| text(source, "id"))
        .collect();
    let mut covered = std::collections::HashSet::new();
    for handoff in records(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_context_handoffs \
         WHERE thread_id = ?1",
        [thread_id],
    )? {
        let delivery = handoff.get("delivery").unwrap_or(&Value::Null);
        if text(&handoff, "toProviderThreadId") == provider_thread_id
            && delivery["nativeThreadId"].as_str() == native_id
            && delivery.is_object()
            && delivery["status"] != "pending"
        {
            for key in ["itemIds", "omittedItemIds"] {
                for id in delivery[key].as_array().into_iter().flatten() {
                    if let Some(id) = id.as_str() {
                        covered.insert(id.to_owned());
                    }
                }
            }
        }
    }
    let history: Vec<Record> = records(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_turn_items WHERE thread_id = ?1 \
           AND type IN ('user_message','assistant_message','command_execution','error', \
             'run_interrupt_result','file_change','proposed_plan') \
         ORDER BY ordinal ASC, turn_item_id ASC",
        [thread_id],
    )?
    .into_iter()
    .filter(|item| text(item, "runId").is_some_and(|id| missed_ids.contains(&id)))
    .collect();
    // Slash command starts carry no images, and a missed run's own accepted attempt predates
    // its unsent input.
    let mut last_prompt = 0;
    for attempt in records(
        transaction,
        "SELECT attempt.payload_json FROM orchestration_v2_projection_run_attempts AS attempt \
         JOIN orchestration_v2_projection_runs AS run ON run.run_id = attempt.run_id \
         WHERE run.thread_id = ?1",
        [thread_id],
    )? {
        let id = text(&attempt, "runId").unwrap_or_default();
        if !text(&attempt, "id").is_some_and(|id| delivered.contains(id))
            || text(&attempt, "providerThreadId") != provider_thread_id
            || missed_ids.contains(&id)
        {
            continue;
        }
        let Some(source) = runs.iter().find(|source| text(source, "id") == Some(id)) else {
            continue;
        };
        let command = match text(source, "userMessageId") {
            Some(message) => crate::threads::control::message(transaction, thread_id, message)?
                .and_then(|message| {
                    message
                        .get("text")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                })
                .is_some_and(|text| super::commands::is_slash_command_message(&text)),
            None => false,
        };
        if !command {
            last_prompt = last_prompt.max(source["ordinal"].as_i64().unwrap_or(0));
        }
    }
    let ordinal_of = |run_id: &str| {
        runs.iter()
            .find(|source| text(source, "id") == Some(run_id))
            .and_then(|source| source["ordinal"].as_i64())
            .unwrap_or(0)
    };
    let attachments = history
        .iter()
        .filter(|item| {
            text(item, "type") == Some("user_message")
                && text(item, "runId").is_some_and(|id| ordinal_of(id) > last_prompt)
        })
        .flat_map(|item| item["attachments"].as_array().cloned().unwrap_or_default())
        .collect();
    let items = history
        .into_iter()
        .filter(|item| !text(item, "id").is_some_and(|id| covered.contains(id)))
        .map(Value::Object)
        .collect();
    Ok(Some(Missed {
        items,
        from: missed_runs[0]["ordinal"].as_i64().unwrap_or(0),
        to: missed_runs[missed_runs.len() - 1]["ordinal"]
            .as_i64()
            .unwrap_or(0),
        runs: runs.into_iter().map(Value::Object).collect(),
        attachments,
    }))
}
