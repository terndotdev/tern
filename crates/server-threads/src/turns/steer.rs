//! Steering by interrupt and restart (`Orchestrator.dispatchSteerIntoRun`, its
//! `interrupt_restart` branch): a message sent to a running turn of a provider without active
//! steering supersedes the run's attempt. The run gets a new attempt and root node whose input is
//! the message, and the `provider-turn.restart` effect interrupts the running turn, waits for it
//! to settle and starts the run again (`EffectWorker`, `ProviderTurnControlService
//! .interruptAndAwaitTerminal`).
//!
//! A provider with active steering (Claude and Codex) takes the message into its running turn
//! instead (`active_steering`): the message joins the run, and the `provider-turn.steer` effect
//! hands it to the provider. When the turn ended first, or the provider declined it, the message
//! is dispatched again as a turn of its own (`EffectWorker`).
//!
//! Own mode takes the steer only on the run's own model and provider thread; a steer that
//! changes either needs the session restart or handoff it brings later.
//!
//! What a steer decides of the rows read here is in `tern-server-thread-plan-model`'s
//! `turns::steer`: the run it goes into, the events and effect of a restart or an active steer,
//! what promoting a queued message checks, parks and moves, and the steers a running turn
//! delivers. This module keeps the reads, in their order and behind the checks they followed.

use rusqlite::{OptionalExtension, Transaction};
use serde_json::{Map, Value, json};

use super::ids;
use super::intake::Message;
use crate::threads::decide::{Event, Plan, Refusal};
use tern_server_threads_model::turns::steer::{
    self as model, Restarted, Sent, Steered, Turn, promoted_message, promoted_run, promoted_shape,
    queued_selection as selection_of, steered_session, waits_for_turn,
};

/// What a restart steer needs from intake.
pub struct Restart<'a> {
    pub thread_id: &'a str,
    pub command_id: &'a str,
    pub message: &'a Message,
    pub target: &'a Map<String, Value>,
    pub model_selection: &'a Value,
    pub cwd: &'a str,
    /// `modelSwitchSince`, measured before the restart.
    pub model_switch: Value,
    /// The steer's `inputIntent`: `steer`, or `promoted_queued_to_steer`.
    pub intent: &'static str,
    /// `thread.model-selection-updated`, for a steer that changes the run's model.
    pub selection_event: Option<Event>,
    pub policy: Policy,
    pub now: String,
}

fn record(
    transaction: &Transaction<'_>,
    sql: &str,
    params: &[&str],
) -> rusqlite::Result<Option<Map<String, Value>>> {
    let stored: Option<String> = transaction
        .prepare_cached(sql)?
        .query_row(rusqlite::params_from_iter(params), |row| row.get(0))
        .optional()?;
    Ok(stored.and_then(|text| serde_json::from_str(&text).ok()))
}

pub use tern_server_threads_model::turns::steer::{
    Facts, Policy, attachments_need_restart, selection_change, steering_execution,
};

/// What `Facts` reads of the store.
struct Reading {
    run_id: String,
    instance: String,
    current: Value,
    target: Value,
    session_capabilities: Option<Value>,
}

/// `queuedRunModelSelection`: a queued message that follows the thread runs on its selection.
fn queued_selection(
    transaction: &Transaction<'_>,
    thread_id: &str,
    thread: &Map<String, Value>,
    queued: &Map<String, Value>,
) -> rusqlite::Result<Value> {
    let message = match queued.get("userMessageId").and_then(Value::as_str) {
        Some(id) => crate::threads::control::message(transaction, thread_id, id)?,
        None => None,
    };
    Ok(selection_of(message.as_ref(), thread, queued))
}

fn reading(
    transaction: &Transaction<'_>,
    thread_id: &str,
    target_run_id: Option<&str>,
    queued_run_id: Option<&str>,
) -> rusqlite::Result<Option<Reading>> {
    use crate::threads::control;
    let Some(thread) = record(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_threads WHERE thread_id = ?1",
        &[thread_id],
    )?
    else {
        return Ok(None);
    };
    let runs = control::runs(transaction, thread_id)?;
    let id = |run: &Map<String, Value>| run.get("id").and_then(Value::as_str).map(str::to_owned);
    let Some(target) = model::steered_run(&runs, target_run_id) else {
        return Ok(None);
    };
    let selection = match queued_run_id
        .and_then(|queued| runs.iter().find(|run| id(run).as_deref() == Some(queued)))
    {
        Some(queued) => queued_selection(transaction, thread_id, &thread, queued)?,
        None if queued_run_id.is_some() => return Ok(None),
        None => thread.get("modelSelection").cloned().unwrap_or(Value::Null),
    };
    let session_capabilities: Option<String> = transaction
        .prepare_cached(
            "SELECT json_extract(session.payload_json, '$.capabilities') \
             FROM orchestration_v2_projection_provider_threads AS thread \
             JOIN orchestration_v2_projection_provider_sessions AS session \
               ON session.provider_session_id = thread.provider_session_id \
             WHERE thread.provider_thread_id = ?1",
        )?
        .query_row(
            [target
                .get("providerThreadId")
                .and_then(Value::as_str)
                .unwrap_or_default()],
            |row| row.get(0),
        )
        .optional()?
        .flatten();
    Ok(Some(Reading {
        run_id: id(target).unwrap_or_default(),
        instance: target
            .get("providerInstanceId")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        current: target.get("modelSelection").cloned().unwrap_or(Value::Null),
        target: selection,
        session_capabilities: session_capabilities
            .and_then(|text| serde_json::from_str(&text).ok()),
    }))
}

impl super::Turns {
    /// The `Facts` of a steer into `target_run_id`, or into the thread's active run, with the
    /// thread's selection or the one `queued_run_id` runs on. `None` when there is no such run.
    pub async fn steer_facts(
        &self,
        thread_id: &str,
        target_run_id: Option<&str>,
        queued_run_id: Option<&str>,
    ) -> Result<Option<Facts>, String> {
        let db = self.db.clone();
        let (thread, target, queued) = (
            thread_id.to_owned(),
            target_run_id.map(str::to_owned),
            queued_run_id.map(str::to_owned),
        );
        let read = tokio::task::spawn_blocking(move || {
            db.read(|tx| reading(tx, &thread, target.as_deref(), queued.as_deref()))
        })
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error: rusqlite::Error| error.to_string())?;
        let Some(read) = read else {
            return Ok(None);
        };
        let adapter_turns = self
            .capabilities(&read.instance)
            .await
            .map(|capabilities| capabilities["turns"].clone())
            .map_err(|error| error.to_string());
        let transition = match &read.session_capabilities {
            Some(capabilities) if model::plans_transition(&read.current, &read.target, true) => {
                Some(
                    self.plan_selection_transition(
                        &read.instance,
                        json!({
                            "current": read.current,
                            "target": read.target,
                            "sessionCapabilities": capabilities,
                        }),
                    )
                    .await
                    .map_err(|error| error.to_string()),
                )
            }
            _ => None,
        };
        Ok(Some(Facts {
            run_id: read.run_id,
            adapter_turns,
            transition,
        }))
    }
}

/// `thread.model-selection-updated` for a steer that changes the model.
pub fn selection_event(
    transaction: &Transaction<'_>,
    thread_id: &str,
    model_selection: &Value,
    now: &str,
) -> rusqlite::Result<Result<Event, Refusal>> {
    let Some(Ok(thread)) = crate::threads::thread::read(transaction, thread_id)? else {
        return Ok(Err(Refusal::Missing));
    };
    Ok(model::selection_event(
        thread,
        thread_id,
        model_selection,
        now,
    ))
}

/// The message as a steer records it, with its turn item's id.
fn sent<'a>(message: &'a Message, item_id: &'a str) -> Sent<'a> {
    Sent {
        message_id: &message.message_id,
        text: &message.text,
        attachments: &message.attachments,
        created_by: &message.created_by,
        creation_source: &message.creation_source,
        scheduled_task_id: message.scheduled_task_id.as_deref(),
        delegated_completion: message.delegated_completion.as_ref(),
        notification: message.notification.as_ref(),
        sender_thread_id: message.sender_thread_id.as_deref(),
        context: message.context.as_ref(),
        item_id,
    }
}

/// The restart's events and its `provider-turn.restart` effect, after `events` (the thread's
/// first visit, when it had none), or an active steer's when the provider takes it into its turn.
pub fn restart(
    transaction: &Transaction<'_>,
    input: Restart<'_>,
    events: Vec<Event>,
) -> rusqlite::Result<Result<Plan, Refusal>> {
    let Restart {
        thread_id,
        command_id,
        message,
        target,
        model_selection,
        cwd,
        model_switch,
        intent,
        selection_event,
        policy,
        now,
    } = input;
    let text = |key: &str| target.get(key).and_then(Value::as_str).unwrap_or_default();
    let run_id = text("id");
    let root_node_id = text("rootNodeId");
    let attempt_id = text("activeAttemptId");
    let provider_thread = record(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_provider_threads \
         WHERE provider_thread_id = ?1",
        &[text("providerThreadId")],
    )?;
    let (provider_thread, session_id) = match steered_session(provider_thread) {
        Ok(steered) => steered,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let provider_turn: Option<String> = transaction
        .prepare_cached(
            "SELECT provider_turn_id FROM orchestration_v2_projection_provider_turns \
             WHERE thread_id = ?1 AND run_attempt_id = ?2 AND status = 'running' \
             ORDER BY ordinal DESC LIMIT 1",
        )?
        .query_row([thread_id, attempt_id], |row| row.get(0))
        .optional()?;
    let Some(provider_turn_id) = provider_turn else {
        return Ok(Err(Refusal::NotApplied(
            "a steer into a run without a running turn".to_owned(),
        )));
    };
    // `getNextTurnItemOrdinal`; the write gives it its place in the run's range.
    let item_ordinal: i64 = transaction
        .prepare_cached(
            "SELECT COALESCE(MAX(ordinal), 0) + 1 FROM orchestration_v2_projection_turn_items \
             WHERE thread_id = ?1",
        )?
        .query_row([thread_id], |row| row.get(0))?;
    let item_id = ids::message_item(&message.message_id);
    let steered = Steered {
        thread_id,
        command_id,
        message: sent(message, &item_id),
        target,
        model_selection,
        provider_thread_id: &provider_thread["id"],
        session_id: &session_id,
        provider_turn_id: &provider_turn_id,
        item_ordinal,
        intent,
        now: &now,
    };
    if policy == Policy::Active {
        return active(transaction, steered, events);
    }
    let attempt_ordinal: i64 = transaction
        .prepare_cached(
            "SELECT COALESCE(MAX(attempt_ordinal), 0) + 1 \
             FROM orchestration_v2_projection_run_attempts WHERE run_id = ?1",
        )?
        .query_row([run_id], |row| row.get(0))?;
    let current_attempt = record(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_run_attempts WHERE attempt_id = ?1",
        &[attempt_id],
    )?;
    let current_root = record(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_nodes WHERE node_id = ?1",
        &[root_node_id],
    )?;
    let (next_attempt_id, next_root_id, scope_id) = (
        ids::run_attempt(run_id, attempt_ordinal),
        ids::root_node_attempt(run_id, attempt_ordinal),
        ids::root_scope(thread_id),
    );
    Ok(Ok(model::restart(
        steered,
        Restarted {
            cwd,
            model_switch,
            selection_event,
            attempt_ordinal,
            next_attempt_id: &next_attempt_id,
            next_root_id: &next_root_id,
            scope_id: &scope_id,
            current_attempt,
            current_root,
        },
        events,
    )))
}

/// The `active_steering` branch of `dispatchSteerIntoRun`: the message joins the running turn's
/// root node, and `provider-turn.steer` hands it to the provider. A user's steer carries the
/// picker's selection, which the thread takes when it differs.
fn active(
    transaction: &Transaction<'_>,
    steered: Steered<'_>,
    mut events: Vec<Event>,
) -> rusqlite::Result<Result<Plan, Refusal>> {
    let thread_id = steered.thread_id;
    if model::carries_selection(&steered.message) {
        let Some(Ok(thread)) = crate::threads::thread::read(transaction, thread_id)? else {
            return Ok(Err(Refusal::Missing));
        };
        match model::active_selection_event(thread, thread_id, steered.model_selection, steered.now)
        {
            Ok(event) => events.extend(event),
            Err(refusal) => return Ok(Err(refusal)),
        }
    }
    let last_ordinal: i64 = transaction
        .prepare_cached(
            "SELECT COALESCE(MAX(ordinal), 0) FROM orchestration_v2_projection_runs \
             WHERE thread_id = ?1",
        )?
        .query_row([thread_id], |row| row.get(0))?;
    Ok(Ok(model::active(steered, events, last_ordinal)))
}

/// `dispatchQueuedMessagePromoteToSteer`: a queued message steers the running turn instead. The
/// queued run is cancelled and its message restarts the target run.
pub fn promote(
    transaction: &Transaction<'_>,
    command_id: &str,
    thread_id: &str,
    queued_run_id: &str,
    target_run_id: &str,
    facts: Option<&Facts>,
    providers_now: i64,
) -> rusqlite::Result<Result<Plan, Refusal>> {
    use crate::threads::control;
    let Some(thread) = record(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_threads WHERE thread_id = ?1",
        &[thread_id],
    )?
    else {
        return Ok(Err(Refusal::Missing));
    };
    if let Err(refusal) = model::promotable(&thread, thread_id) {
        return Ok(Err(refusal));
    }
    let runs = control::runs(transaction, thread_id)?;
    let text = |run: &Map<String, Value>, key: &str| {
        run.get(key).and_then(Value::as_str).map(str::to_owned)
    };
    let queued = match promoted_run(&runs, queued_run_id) {
        Ok(queued) => queued,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let queued_message = match text(queued, "userMessageId") {
        Some(id) => control::message(transaction, thread_id, &id)?,
        None => None,
    };
    let queued_message = match promoted_message(queued_run_id, queued, queued_message) {
        Ok(message) => message,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let model_selection = queued_selection(transaction, thread_id, &thread, queued)?;
    let target = runs
        .iter()
        .find(|run| text(run, "id").as_deref() == Some(target_run_id));
    let target_message = match target.and_then(|target| text(target, "userMessageId")) {
        Some(id) => control::message(transaction, thread_id, &id)?,
        None => None,
    };
    let now = crate::threads::thread::iso(providers_now);
    match promoted_shape(
        thread_id,
        &runs,
        queued,
        &queued_message,
        target_message.as_ref(),
        &now,
    ) {
        Ok(Some(plan)) => return Ok(Ok(plan)),
        Ok(None) => {}
        Err(refusal) => return Ok(Err(refusal)),
    }
    let turn = Turn {
        target,
        target_run_id,
        turn_running: match target {
            Some(target) => turn_running(transaction, thread_id, target)?,
            None => false,
        },
        stopped: stop_reached(transaction, thread_id, target_run_id)?,
    };
    if waits_for_turn(&turn) {
        return Ok(model::park(thread_id, queued, target_run_id, facts, &now));
    }
    let target = match model::steered_target(&turn) {
        Ok(target) => target,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let attachments = queued_message
        .get("attachments")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let selection_changed = match selection_change(facts, target, &model_selection) {
        Ok(changed) => changed,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let turns = super::intake::session_turn_capabilities(transaction, target)?;
    let policy = match steering_execution(&turns, attachments_need_restart(&turns, &attachments)) {
        Ok(policy) => policy,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let Some(cwd) = super::intake::workspace(
        transaction,
        &match crate::threads::thread::read(transaction, thread_id)? {
            Some(Ok(thread)) => thread,
            _ => return Ok(Err(Refusal::Missing)),
        },
    )?
    else {
        return Ok(Err(Refusal::NotApplied(
            "a thread whose project is gone".to_owned(),
        )));
    };
    let events = control::cancellation(transaction, thread_id, queued, &now)?;
    let model_switch = super::intake::model_switch_since(transaction, thread_id, &model_selection)?;
    let selection_event = if selection_changed {
        match selection_event(transaction, thread_id, &model_selection, &now)? {
            Ok(event) => Some(event),
            Err(refusal) => return Ok(Err(refusal)),
        }
    } else {
        None
    };
    let message = Message {
        message_id: text(&queued_message, "id").unwrap_or_default(),
        text: text(&queued_message, "text").unwrap_or_default(),
        attachments,
        created_by: text(&queued_message, "createdBy").unwrap_or_default(),
        creation_source: text(&queued_message, "creationSource").unwrap_or_default(),
        prepare: None,
        title_seed: None,
        queue: false,
        delivery_intent: None,
        notification: None,
        delegated_completion: None,
        restart_continuation_of: None,
        manual_continuation_of: None,
        usage_limit_continuation_of: None,
        usage_limit_recovery_request_id: None,
        switch: None,
        fork: None,
        import: None,
        fresh_context: false,
        scheduled_task_id: text(&queued_message, "scheduledTaskId"),
        explicit_queue: false,
        steer: None,
        sender_thread_id: text(&queued_message, "senderThreadId"),
        explicit_steer: None,
        context: queued_message.get("context").cloned(),
        limit: None,
    };
    restart(
        transaction,
        Restart {
            thread_id,
            command_id,
            message: &message,
            target,
            model_selection: &model_selection,
            cwd: &cwd,
            model_switch,
            intent: "promoted_queued_to_steer",
            selection_event,
            policy,
            now,
        },
        events,
    )
}

/// Whether the run's attempt has a running provider turn.
pub fn turn_running(
    transaction: &Transaction<'_>,
    thread_id: &str,
    run: &Map<String, Value>,
) -> rusqlite::Result<bool> {
    transaction
        .prepare_cached(
            "SELECT EXISTS (SELECT 1 FROM orchestration_v2_projection_provider_turns \
             WHERE thread_id = ?1 AND run_attempt_id = ?2 AND status = 'running')",
        )?
        .query_row(
            [
                thread_id,
                run.get("activeAttemptId")
                    .and_then(Value::as_str)
                    .unwrap_or_default(),
            ],
            |row| row.get(0),
        )
}

/// `stopReachedRun`: Stop asked the run to stop.
pub fn stop_reached(
    transaction: &Transaction<'_>,
    thread_id: &str,
    run_id: &str,
) -> rusqlite::Result<bool> {
    transaction
        .prepare_cached(
            "SELECT EXISTS (SELECT 1 FROM orchestration_v2_projection_turn_items \
             WHERE thread_id = ?1 AND run_id = ?2 AND type = 'run_interrupt_request')",
        )?
        .query_row([thread_id, run_id], |row| row.get(0))
}

impl super::Turns {
    /// `deliverDeferredSteers`: once a run's turn runs, the steers parked for it are promoted to
    /// steer it, one after another.
    pub(crate) fn deliver_parked_steers(
        self: &std::sync::Arc<Self>,
        thread_id: &str,
        attempt_id: &str,
    ) {
        let (turns, thread_id, attempt_id) =
            (self.clone(), thread_id.to_owned(), attempt_id.to_owned());
        tokio::spawn(async move {
            let db = turns.db.clone();
            let (thread, attempt) = (thread_id.clone(), attempt_id.clone());
            let parked = tokio::task::spawn_blocking(move || {
                db.read(|tx| {
                    let runs = crate::threads::control::runs(tx, &thread)?;
                    Ok::<_, rusqlite::Error>(model::parked_for(&runs, &attempt))
                })
            })
            .await;
            let Ok(Ok(Some((run_id, parked)))) = parked else {
                return;
            };
            let Some(send) = turns.commands.get() else {
                return;
            };
            for queued in parked {
                send(json!({
                    "type": "queued-message.promote-to-steer",
                    "commandId": format!("command:deferred-steer:{queued}:{run_id}:{attempt_id}"),
                    "threadId": thread_id,
                    "queuedRunId": queued,
                    "targetRunId": run_id,
                }))
                .await;
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_provider_with_active_steering_takes_the_steer_into_its_turn() {
        let both = json!({
            "supportsActiveSteering": true,
            "supportsInterrupt": true,
            "supportsSteeringByInterruptRestart": true,
        });
        assert_eq!(steering_execution(&both, false), Ok(Policy::Active));
        // Attachments the turn cannot take, or an explicit restart, restart it.
        assert_eq!(steering_execution(&both, true), Ok(Policy::Restart));
        let restart_only = json!({
            "supportsInterrupt": true,
            "supportsSteeringByInterruptRestart": true,
        });
        assert_eq!(
            steering_execution(&restart_only, false),
            Ok(Policy::Restart)
        );
        let active_only = json!({ "supportsActiveSteering": true });
        assert!(steering_execution(&active_only, true).is_err());
        assert!(steering_execution(&json!({}), false).is_err());
    }
}
