//! Moving a turn to a fresh native session with the kept conversation handed over
//! (`ProviderTurnStartService`: the resume decision, `prepareRecoveryHandoff`, `recoveryRecords`,
//! and `startWithHandoffs`' delivery), when a provider cannot truncate its conversation after a
//! rewind kept turns (`rollback::native_session_misses_kept_turns`) or when resuming an existing
//! native session fails (`resume_failed`).
//!
//! The start marks the old native thread broken, asks the session for a fresh one
//! (`ensureThread` with `forceNewNativeThread`), and records a `full_thread_summary` handoff of
//! the kept history with its transfer and a "Recovered context" item at the run's start. Before
//! the turn starts, [`deliver_context_handoffs`] fits the handoff into the turn's budget and the
//! prompt carries it ahead of the user's text (`withInlineContext`); the handoff is recorded
//! `pending` on the native thread, then `inline` once the provider accepted the turn.
//!
//! What a handoff carries, which ones a run delivers and how they fit its budget are decided in
//! `tern-server-threads-model`'s `turns::handoff`, re-exported here. This module reads the
//! configured cap, allocates the ids, asks the session for its context window, injection and a
//! fresh native thread, and writes the records.

use std::sync::Arc;

use jiff::Timestamp;
use rusqlite::{OptionalExtension, Transaction};
use serde_json::{Map, Value, json};
use tern_server_provider::{Operation, SessionRuntime};
use tern_server_threads_model::turns::handoff::recover::{
    self, Attempts, FreshThread, Reach, Recovered,
};
pub use tern_server_threads_model::turns::handoff::recover::{Missed, RecoveryReason};
use tern_server_threads_model::turns::handoff::{self as decide, EXCEEDED, UNCERTAIN};
pub use tern_server_threads_model::turns::handoff::{
    CONTEXT_HANDOFF_FIELDS, PrepareInput, PreparedHandoff, handoff_budget, handoff_byte_cap,
    historical_message, render_history, select_history,
};

use super::batch::Batch;
use super::ids;
use super::start::{NotStarted, run_current, write_events};
use super::write::{self, Domain, Writer};
use super::{Session, Turns};
use crate::threads::thread::iso;

/// `handoffTokenCapConfig`: reads `TERN_CONTEXT_HANDOFF_TOKEN_CAP`, defaulting to 16,000 and
/// clamping to `[1024, 64000]`.
pub fn handoff_token_cap() -> i64 {
    decide::token_cap(
        std::env::var("TERN_CONTEXT_HANDOFF_TOKEN_CAP")
            .ok()
            .as_deref(),
    )
}

/// `ContextHandoffService.prepareProviderHandoff` + `transferId` allocation.
pub fn prepare_provider_handoff(mut input: PrepareInput<'_>) -> PreparedHandoff {
    let thread_id = input.thread_id;
    let transfer_id = decide::transfer_id(input.transfer_id.take(), input.transfer_type, |kind| {
        ids::context_transfer(kind, thread_id, thread_id)
    });
    let handoff_id = ids::allocate_context_handoff(
        input.thread_id,
        input.from_provider_instance_id,
        input.to_provider_instance_id,
    );
    decide::prepare_provider_handoff(
        input,
        transfer_id,
        handoff_id,
        handoff_byte_cap(handoff_token_cap()),
    )
}

/// `ContextHandoffService.prepareLegacyImport` (replaces `handoffs.prepareLegacyImport`).
pub fn prepare_legacy_import(
    thread_id: &str,
    target_run_id: &str,
    to_provider_thread_id: &str,
    to_provider_instance_id: &str,
    items: &[Value],
    created_at: &str,
) -> Value {
    let handoff_id = ids::allocate_context_handoff(thread_id, "legacy", to_provider_instance_id);
    decide::prepare_legacy_import(
        thread_id,
        target_run_id,
        to_provider_thread_id,
        items,
        created_at,
        handoff_id,
        handoff_byte_cap(handoff_token_cap()),
    )
}

/// Result of `deliver_context_handoffs`.
#[derive(Default)]
pub struct DeliveredHandoffs {
    pub context: String,
    pub delivered: Vec<Value>,
}

/// Input to `deliver_context_handoffs` (replaces `handoffs.deliver`).
pub struct DeliverInput<'a> {
    pub handoffs: &'a [Value],
    pub provider_thread: &'a Map<String, Value>,
    pub model_selection: &'a Value,
    pub cwd: &'a str,
    pub user_text: &'a str,
    pub attachments: &'a [Value],
    pub native_context_estimate: i64,
    pub already_delivered_item_ids: &'a [Value],
    pub defer_inline: bool,
}

/// `deliverContextHandoffs` on the session's runtime, with `handoffBudget`.
/// Calls `persist` around native injection and before inline prompt delivery.
pub async fn deliver_context_handoffs(
    runtime: &dyn SessionRuntime,
    input: DeliverInput<'_>,
    persist: impl Fn(&[Value]),
) -> Result<DeliveredHandoffs, String> {
    let native_thread_id = decide::native_thread_id(input.provider_thread);
    let pending = decide::undelivered(input.handoffs, native_thread_id);
    let supports_inject = runtime.supports(Operation::InjectHistory);
    if decide::nothing_to_deliver(&pending, input.defer_inline, supports_inject) {
        return Ok(DeliveredHandoffs::default());
    }

    let model_context_window = runtime
        .context_window(json!({
            "modelSelection": input.model_selection,
            "previousSelection": input.model_selection,
            "cwd": input.cwd,
        }))
        .await
        .ok()
        .and_then(|answer| decide::answered_window(&answer));
    let budget = handoff_budget(
        handoff_token_cap(),
        input.user_text,
        input.attachments,
        input.provider_thread,
        input.native_context_estimate,
        model_context_window,
    );

    let Some(selected) = decide::fit(
        &pending,
        input.provider_thread,
        input.already_delivered_item_ids,
        budget,
    ) else {
        if input.defer_inline {
            return Ok(DeliveredHandoffs::default());
        }
        return Err(EXCEEDED.to_owned());
    };
    let make_records =
        |status: &str| decide::delivery_records(&pending, native_thread_id, status, &selected);

    if supports_inject && native_thread_id.is_some() {
        if decide::uncertain(&pending, native_thread_id) {
            return Err(UNCERTAIN.to_owned());
        }
        persist(&make_records("pending"));
        let injected = runtime
            .run(
                Operation::InjectHistory,
                decide::inject_input(input.provider_thread, &selected),
            )
            .await
            .map_err(|error| error.to_string())?;
        if injected == Value::Bool(true) {
            persist(&make_records("injected"));
            return Ok(DeliveredHandoffs::default());
        }
    } else {
        persist(&make_records("pending"));
    }

    if input.defer_inline {
        let restored: Vec<Value> = pending.iter().map(|h| (*h).clone()).collect();
        persist(&restored);
        return Ok(DeliveredHandoffs::default());
    }

    Ok(DeliveredHandoffs {
        context: render_history(&selected.messages, &selected.context),
        delivered: make_records("inline"),
    })
}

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
    )?;
    let items = recover::kept_history(items, &runs, boundary, run_ordinal);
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
        if recover::marks_broken(provider_thread) {
            let now = iso(Timestamp::now().as_millisecond());
            let broken = recover::broken(provider_thread, &now);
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
        let input = FreshThread {
            thread_id: &thread_id,
            title: &context.thread["title"],
            model_selection,
            runtime_policy,
            provider_session_id: &session.id,
            provider_thread,
            reason,
        }
        .input();
        let replacement = session
            .runtime
            .run(Operation::EnsureThread, input)
            .await
            .map_err(|error| NotStarted::of("start a fresh provider thread", &error))?
            .as_object()
            .cloned()
            .unwrap_or_default();
        if recover::returned_existing(&replacement, provider_thread) {
            return Err(recover::RETURNED_EXISTING.to_owned().into());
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
        let (from, to) = recover::covered(boundary, run_ordinal);
        let created_at = iso(Timestamp::now().as_millisecond());
        let provider_thread_id = text(provider_thread, "id").unwrap_or_default().to_owned();
        let from_instance = provider_thread["providerInstanceId"].clone();
        let run_values: Vec<Value> = runs.iter().cloned().map(Value::Object).collect();
        let item_values: Vec<Value> = items.into_iter().map(Value::Object).collect();
        let prepared = prepare_provider_handoff(PrepareInput {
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
            covered_to: to,
            strategy: "full_thread_summary",
            runs: &run_values,
            items: &item_values,
            created_at: &created_at,
        });
        let handoff = prepared.handoff;
        let transfer_id = prepared.transfer_id;

        let item_id = ids::run_signal_item(&run_id, "resume-fallback-handoff");
        let (item, transfer) = Recovered {
            thread_id: &thread_id,
            run_id: &run_id,
            run: &context.run,
            node_id: &context.root_node["id"],
            provider_thread_id: &provider_thread_id,
            from_instance: &from_instance,
            run_instance: &run_instance,
            runs: &runs,
            handoff: &handoff,
            transfer_id,
            item_id: &item_id,
            created_at: &created_at,
        }
        .records();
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
    let target = match recover::reach(handoff, run, any_provider_thread) {
        Reach::Taken => return Ok(true),
        Reach::Passed => return Ok(false),
        Reach::Source(target) => target,
    };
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
    let mut sources_kept = Vec::new();
    for id in recover::sources(handoff) {
        sources_kept.push(
            transaction
                .prepare_cached(
                    "SELECT EXISTS (SELECT 1 FROM \
                     orchestration_v2_projection_provider_threads \
                     WHERE thread_id = ?1 AND provider_thread_id = ?2)",
                )?
                .query_row([thread_id, id], |row| row.get::<_, bool>(0))?,
        );
    }
    Ok(recover::source_pending(
        handoff,
        status.as_deref(),
        source_text.flatten().as_deref(),
        &sources_kept,
    ))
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
    Ok((
        pending,
        recover::delivered_item_ids(&handoffs, provider_thread),
    ))
}

/// What a run hands its provider thread of earlier runs that never reached it
/// (`prepareRetryHandoff`), from the thread's provider turns, runs, handoffs, history and
/// attempts, with the message of each attempt that may hold the last prompt the provider took.
pub(super) fn missed(
    transaction: &Transaction<'_>,
    thread_id: &str,
    run: &Record,
    provider_thread: &Record,
    native_id: Option<&str>,
) -> rusqlite::Result<Option<Missed>> {
    let provider_thread_id = text(provider_thread, "id");
    let ordinal = run["ordinal"].as_i64().unwrap_or(0);
    let attempts = Attempts::of(&records(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_provider_turns WHERE thread_id = ?1",
        [thread_id],
    )?);
    let runs = records(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_runs WHERE thread_id = ?1 \
         ORDER BY ordinal ASC",
        [thread_id],
    )?;
    let missed_runs = recover::missed_runs(&runs, ordinal, provider_thread_id, &attempts);
    if missed_runs.is_empty() {
        return Ok(None);
    }
    let span = recover::span(&missed_runs);
    let missed_ids: Vec<&str> = missed_runs
        .iter()
        .filter_map(|source| text(source, "id"))
        .collect();
    let covered = recover::covered_items(
        &records(
            transaction,
            "SELECT payload_json FROM orchestration_v2_projection_context_handoffs \
             WHERE thread_id = ?1",
            [thread_id],
        )?,
        provider_thread_id,
        native_id,
    );
    let history = recover::missed_history(
        records(
            transaction,
            "SELECT payload_json FROM orchestration_v2_projection_turn_items WHERE thread_id = ?1 \
               AND type IN ('user_message','assistant_message','command_execution','error', \
                 'run_interrupt_result','file_change','proposed_plan') \
             ORDER BY ordinal ASC, turn_item_id ASC",
            [thread_id],
        )?,
        &missed_ids,
    );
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
        let Some(source) =
            recover::prompted_run(&attempt, &attempts, provider_thread_id, &missed_ids, &runs)
        else {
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
    Ok(Some(recover::missed(
        history,
        &covered,
        span,
        runs,
        last_prompt,
    )))
}
