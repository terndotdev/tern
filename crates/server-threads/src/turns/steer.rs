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

use rusqlite::{OptionalExtension, Transaction};
use serde_json::{Map, Value, json};

use super::ids;
use super::intake::Message;
use super::schemas::{self, RUN, ordered};
use crate::threads::decide::{Effect, Event, Plan, Refusal};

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

fn refused(what: &str) -> Refusal {
    Refusal::NotApplied(what.to_owned())
}

/// What deciding a steer needs from the provider, asked before the command is decided: the
/// adapter's turn capabilities (`getCapabilities`), which a steer for a turn that has not started
/// is checked against, and how the adapter takes the steer's change of model
/// (`planSelectionTransition`), when the steer changes it.
#[derive(Debug, Clone, PartialEq)]
pub struct Facts {
    /// The run they were read for.
    pub run_id: String,
    pub adapter_turns: Result<Value, String>,
    pub transition: Option<Result<Value, String>>,
}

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
    Ok(
        if message
            .is_some_and(|message| message.get("followsThreadSelection") == Some(&json!(true)))
        {
            thread.get("modelSelection").cloned().unwrap_or(Value::Null)
        } else {
            queued.get("modelSelection").cloned().unwrap_or(Value::Null)
        },
    )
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
    let target = match target_run_id {
        Some(target) => runs.iter().find(|run| id(run).as_deref() == Some(target)),
        None => runs.iter().find(|run| control::is_active(run)),
    };
    let Some(target) = target else {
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
        // Only a turn running on a session is steered, and only on its own instance.
        let transition = match &read.session_capabilities {
            Some(capabilities)
                if read.current["instanceId"] == read.target["instanceId"]
                    && !super::selection::selections_equal(&read.current, &read.target) =>
            {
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

/// How a steer reaches the provider's running turn (`decideSteeringExecution`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Policy {
    /// Into the running turn, as it runs (`active_steering`).
    Active,
    /// By interrupting the turn and starting it again with the message (`interrupt_restart`).
    Restart,
}

/// `decideSteeringExecution`.
pub fn steering_execution(turns: &Value, force_restart: bool) -> Result<Policy, Refusal> {
    if !force_restart && turns["supportsActiveSteering"] == true {
        return Ok(Policy::Active);
    }
    if turns["supportsInterrupt"] == true && turns["supportsSteeringByInterruptRestart"] == true {
        return Ok(Policy::Restart);
    }
    Err(Refusal::Dispatch(
        "The provider cannot steer the running turn.".to_owned(),
    ))
}

/// How the steer takes its change of model (`planSelectionTransition`): `Ok(true)` when the
/// selection changed, refused when the adapter rejects it or needs a new session or a handoff.
pub fn selection_change(
    facts: Option<&Facts>,
    target: &Map<String, Value>,
    model_selection: &Value,
) -> Result<bool, Refusal> {
    let current = target.get("modelSelection").unwrap_or(&Value::Null);
    if super::selection::selections_equal(current, model_selection) {
        return Ok(false);
    }
    if current["instanceId"] != model_selection["instanceId"] {
        return Err(refused(
            "a steer that moves the running turn to another provider instance",
        ));
    }
    let target_id = target.get("id").and_then(Value::as_str).unwrap_or_default();
    let Some(Some(transition)) = facts
        .filter(|facts| facts.run_id == target_id)
        .map(|facts| facts.transition.as_ref())
    else {
        return Err(refused("a steer whose run changed while it was decided"));
    };
    let transition = transition.as_ref().map_err(|error| {
        Refusal::Dispatch(format!(
            "The provider could not plan the model change: {error}"
        ))
    })?;
    match transition["type"].as_str() {
        Some("apply_on_next_turn") => Ok(true),
        Some("reject") => Err(Refusal::Dispatch(
            transition["reason"].as_str().unwrap_or_default().to_owned(),
        )),
        _ => Err(refused(
            "a steer whose model change restarts the provider's session or hands its context \
             over",
        )),
    }
}

/// `thread.model-selection-updated` for a steer that changes the model.
pub fn selection_event(
    transaction: &Transaction<'_>,
    thread_id: &str,
    model_selection: &Value,
    now: &str,
) -> rusqlite::Result<Result<Event, Refusal>> {
    let Some(Ok(mut thread)) = crate::threads::thread::read(transaction, thread_id)? else {
        return Ok(Err(Refusal::Missing));
    };
    thread.set("providerInstanceId", model_selection["instanceId"].clone());
    thread.set("modelSelection", model_selection.clone());
    thread.set("updatedAt", json!(now));
    let Ok(payload) = thread.encode() else {
        return Ok(Err(refused("a thread Rust cannot write exactly")));
    };
    Ok(Ok(Event {
        kind: "thread.model-selection-updated",
        thread_id: thread_id.to_owned(),
        provider_instance_id: model_selection["instanceId"].as_str().map(str::to_owned),
        occurred_at: now.to_owned(),
        thread: Some(payload.clone()),
        payload,
        ..Event::default()
    }))
}

/// The restart's events and its `provider-turn.restart` effect, after `events` (the thread's
/// first visit, when it had none).
pub fn restart(
    transaction: &Transaction<'_>,
    input: Restart<'_>,
    mut events: Vec<Event>,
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
    let run_id = text("id").to_owned();
    let root_node_id = text("rootNodeId").to_owned();
    let attempt_id = text("activeAttemptId").to_owned();
    let instance = text("providerInstanceId").to_owned();
    let Some(provider_thread) = record(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_provider_threads \
         WHERE provider_thread_id = ?1",
        &[text("providerThreadId")],
    )?
    else {
        return Ok(Err(refused(
            "a steer into a run without its provider thread",
        )));
    };
    let Some(session_id) = provider_thread
        .get("providerSessionId")
        .and_then(Value::as_str)
        .map(str::to_owned)
    else {
        return Ok(Err(refused(
            "a steer into a run whose provider thread has no session",
        )));
    };
    let provider_turn: Option<String> = transaction
        .prepare_cached(
            "SELECT provider_turn_id FROM orchestration_v2_projection_provider_turns \
             WHERE thread_id = ?1 AND run_attempt_id = ?2 AND status = 'running' \
             ORDER BY ordinal DESC LIMIT 1",
        )?
        .query_row([thread_id, attempt_id.as_str()], |row| row.get(0))
        .optional()?;
    let Some(provider_turn_id) = provider_turn else {
        return Ok(Err(refused("a steer into a run without a running turn")));
    };
    // `getNextTurnItemOrdinal`; the write gives it its place in the run's range.
    let item_ordinal: i64 = transaction
        .prepare_cached(
            "SELECT COALESCE(MAX(ordinal), 0) + 1 FROM orchestration_v2_projection_turn_items \
             WHERE thread_id = ?1",
        )?
        .query_row([thread_id], |row| row.get(0))?;
    let provider_thread_id = provider_thread["id"].clone();
    if policy == Policy::Active {
        return active(
            transaction,
            Active {
                thread_id,
                command_id,
                message,
                run_id: &run_id,
                root_node_id: &root_node_id,
                instance: &instance,
                provider_thread_id: &provider_thread_id,
                session_id: &session_id,
                provider_turn_id: &provider_turn_id,
                item_ordinal,
                model_selection,
                intent,
                now: &now,
            },
            events,
        );
    }
    let attempt_ordinal: i64 = transaction
        .prepare_cached(
            "SELECT COALESCE(MAX(attempt_ordinal), 0) + 1 \
             FROM orchestration_v2_projection_run_attempts WHERE run_id = ?1",
        )?
        .query_row([run_id.as_str()], |row| row.get(0))?;
    let next_attempt_id = ids::run_attempt(&run_id, attempt_ordinal);
    let next_root_id = ids::root_node_attempt(&run_id, attempt_ordinal);
    let current_attempt = record(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_run_attempts WHERE attempt_id = ?1",
        &[&attempt_id],
    )?;
    let current_root = record(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_nodes WHERE node_id = ?1",
        &[&root_node_id],
    )?;
    let scope_id = ids::root_scope(thread_id);
    let event = |kind: &'static str, node: &str, payload: Map<String, Value>| Event {
        kind,
        thread_id: thread_id.to_owned(),
        run_id: Some(run_id.clone()),
        node_id: Some(node.to_owned()),
        provider_instance_id: Some(instance.clone()),
        occurred_at: now.clone(),
        payload,
        ..Event::default()
    };
    let with = |record: &Map<String, Value>, changes: &[(&str, Value)]| {
        let mut out = record.clone();
        for (key, value) in changes {
            out.insert((*key).to_owned(), value.clone());
        }
        out
    };
    if let Some(attempt) = &current_attempt {
        events.push(event(
            "run-attempt.updated",
            &root_node_id,
            with(
                attempt,
                &[("status", json!("superseded")), ("completedAt", json!(now))],
            ),
        ));
    }
    if let Some(node) = &current_root {
        events.push(event(
            "node.updated",
            &root_node_id,
            with(
                node,
                &[
                    ("status", json!("interrupted")),
                    ("completedAt", json!(now)),
                ],
            ),
        ));
    }
    events.extend(selection_event);
    events.push(event(
        "run.updated",
        &next_root_id,
        schemas::with(
            target,
            &[
                ("providerInstanceId", json!(instance)),
                ("modelSelection", model_selection.clone()),
                ("providerThreadId", provider_thread_id.clone()),
                ("rootNodeId", json!(next_root_id)),
                ("activeAttemptId", json!(next_attempt_id)),
                ("userMessageId", json!(message.message_id)),
                ("status", json!("starting")),
                (
                    "contextHandoffId",
                    target
                        .get("contextHandoffId")
                        .cloned()
                        .unwrap_or(Value::Null),
                ),
            ],
            RUN,
        ),
    ));
    events.push(event(
        "run-attempt.created",
        &next_root_id,
        ordered(&[
            ("id", json!(next_attempt_id)),
            ("runId", json!(run_id)),
            ("attemptOrdinal", json!(attempt_ordinal)),
            ("rootNodeId", json!(next_root_id)),
            ("providerInstanceId", json!(instance)),
            ("providerThreadId", provider_thread_id.clone()),
            ("providerTurnId", Value::Null),
            ("reason", json!("steering_restart")),
            ("status", json!("pending")),
            ("startedAt", Value::Null),
            ("completedAt", Value::Null),
        ]),
    ));
    events.push(event(
        "node.updated",
        &next_root_id,
        ordered(&[
            ("id", json!(next_root_id)),
            ("threadId", json!(thread_id)),
            ("runId", json!(run_id)),
            ("parentNodeId", Value::Null),
            ("rootNodeId", json!(next_root_id)),
            ("kind", json!("root_turn")),
            ("status", json!("pending")),
            ("countsForRun", json!(true)),
            ("providerThreadId", provider_thread_id.clone()),
            ("providerTurnId", Value::Null),
            ("nativeItemRef", Value::Null),
            ("runtimeRequestId", Value::Null),
            ("checkpointScopeId", json!(scope_id)),
            ("startedAt", Value::Null),
            ("completedAt", Value::Null),
        ]),
    ));
    events.push(event(
        "checkpoint-scope.created",
        &next_root_id,
        ordered(&[
            ("id", json!(scope_id)),
            ("threadId", json!(thread_id)),
            ("runId", json!(run_id)),
            ("nodeId", json!(next_root_id)),
            ("parentScopeId", Value::Null),
            ("providerThreadId", provider_thread_id.clone()),
            ("kind", json!("root_run")),
            ("ordinalWithinParent", json!(0)),
            ("advancesAppRunCount", json!(true)),
            ("cwd", json!(cwd)),
            ("createdAt", json!(now)),
        ]),
    ));
    let (stored, item) = steering_records(
        thread_id,
        &run_id,
        &next_root_id,
        &provider_thread_id,
        Value::Null,
        message,
        intent,
        item_ordinal,
        model_switch,
        &now,
    );
    events.push(event("message.updated", &next_root_id, stored));
    events.push(event("turn-item.updated", &next_root_id, item));
    let effects = vec![Effect {
        id: format!("effect:{command_id}:provider-turn.restart:{provider_turn_id}"),
        request: json!({
            "type": "provider-turn.restart",
            "providerSessionId": session_id,
            "providerThreadId": provider_thread_id,
            "providerTurnId": provider_turn_id,
            "interruptedAttemptId": attempt_id,
            "runId": run_id,
        }),
    }];
    Ok(Ok(Plan {
        events,
        effects,
        ..Plan::default()
    }))
}

/// `appendSteeringMessage`: the steer's message and its turn item, on `node_id` of the run.
#[allow(clippy::too_many_arguments)]
fn steering_records(
    thread_id: &str,
    run_id: &str,
    node_id: &str,
    provider_thread_id: &Value,
    provider_turn_id: Value,
    message: &Message,
    intent: &str,
    item_ordinal: i64,
    model_switch: Value,
    now: &str,
) -> (Map<String, Value>, Map<String, Value>) {
    let mut stored = ordered(&[
        ("createdBy", json!(message.created_by)),
        ("creationSource", json!(message.creation_source)),
        ("id", json!(message.message_id)),
        ("threadId", json!(thread_id)),
        ("runId", json!(run_id)),
        ("nodeId", json!(node_id)),
        ("role", json!("user")),
        ("text", json!(message.text)),
        ("attachments", json!(message.attachments)),
        ("streaming", json!(false)),
        ("createdAt", json!(now)),
        ("updatedAt", json!(now)),
    ]);
    if let Some(task) = &message.scheduled_task_id {
        stored.shift_insert(2, "scheduledTaskId".into(), json!(task));
    }
    if let Some(notification) = &message.notification {
        stored.shift_insert(0, "notification".into(), notification.clone());
    }
    let mut item = ordered(&[
        ("id", json!(ids::message_item(&message.message_id))),
        ("threadId", json!(thread_id)),
        ("runId", json!(run_id)),
        ("nodeId", json!(node_id)),
        ("providerThreadId", provider_thread_id.clone()),
        ("providerTurnId", provider_turn_id),
        ("nativeItemRef", Value::Null),
        ("parentItemId", Value::Null),
        ("ordinal", json!(item_ordinal)),
        ("status", json!("completed")),
        ("title", Value::Null),
        ("startedAt", json!(now)),
        ("completedAt", json!(now)),
        ("updatedAt", json!(now)),
        ("createdBy", json!(message.created_by)),
        ("creationSource", json!(message.creation_source)),
        ("type", json!("user_message")),
        ("messageId", json!(message.message_id)),
        ("inputIntent", json!(intent)),
        ("text", json!(message.text)),
        ("attachments", json!(message.attachments)),
    ]);
    if let Some(task) = &message.scheduled_task_id {
        item.shift_insert(2, "scheduledTaskId".into(), json!(task));
    }
    let sender = message
        .sender_thread_id
        .as_ref()
        .map(|sender| json!(sender));
    super::intake::message_with_sender(&mut stored, sender.as_ref());
    super::intake::item_with_sender(&mut item, sender.as_ref());
    crate::composer_context::insert(&mut stored, message.context.as_ref());
    crate::composer_context::insert(&mut item, message.context.as_ref());
    if !model_switch.is_null() {
        item.insert("modelSwitch".into(), model_switch);
    }
    (stored, item)
}

/// What an active steer needs, read by `restart` before it branches.
struct Active<'a> {
    thread_id: &'a str,
    command_id: &'a str,
    message: &'a Message,
    run_id: &'a str,
    root_node_id: &'a str,
    instance: &'a str,
    provider_thread_id: &'a Value,
    session_id: &'a str,
    provider_turn_id: &'a str,
    item_ordinal: i64,
    model_selection: &'a Value,
    intent: &'a str,
    now: &'a str,
}

/// The `active_steering` branch of `dispatchSteerIntoRun`: the message joins the running turn's
/// root node, and `provider-turn.steer` hands it to the provider. A user's steer carries the
/// picker's selection, which the thread takes when it differs.
fn active(
    transaction: &Transaction<'_>,
    input: Active<'_>,
    mut events: Vec<Event>,
) -> rusqlite::Result<Result<Plan, Refusal>> {
    let Active {
        thread_id,
        command_id,
        message,
        run_id,
        root_node_id,
        instance,
        provider_thread_id,
        session_id,
        provider_turn_id,
        item_ordinal,
        model_selection,
        intent,
        now,
    } = input;
    let carries_selection = message.notification.is_none();
    if carries_selection {
        let Some(Ok(mut thread)) = crate::threads::thread::read(transaction, thread_id)? else {
            return Ok(Err(Refusal::Missing));
        };
        let current = thread.get("modelSelection").cloned().unwrap_or(Value::Null);
        let instance_changed =
            thread.provider_instance_id() != model_selection["instanceId"].as_str();
        if instance_changed || !super::selection::selections_equal(&current, model_selection) {
            thread.set("providerInstanceId", model_selection["instanceId"].clone());
            thread.set("modelSelection", model_selection.clone());
            thread.set("updatedAt", json!(now));
            let Ok(payload) = thread.encode() else {
                return Ok(Err(refused("a thread Rust cannot write exactly")));
            };
            events.push(Event {
                kind: if instance_changed {
                    "thread.provider-switched"
                } else {
                    "thread.model-selection-updated"
                },
                thread_id: thread_id.to_owned(),
                provider_instance_id: model_selection["instanceId"].as_str().map(str::to_owned),
                occurred_at: now.to_owned(),
                thread: Some(payload.clone()),
                payload,
                ..Event::default()
            });
        }
    }
    let (stored, item) = steering_records(
        thread_id,
        run_id,
        root_node_id,
        provider_thread_id,
        json!(provider_turn_id),
        message,
        intent,
        item_ordinal,
        Value::Null,
        now,
    );
    for (kind, payload) in [("message.updated", stored), ("turn-item.updated", item)] {
        events.push(Event {
            kind,
            thread_id: thread_id.to_owned(),
            run_id: Some(run_id.to_owned()),
            node_id: Some(root_node_id.to_owned()),
            provider_instance_id: Some(instance.to_owned()),
            occurred_at: now.to_owned(),
            payload,
            ..Event::default()
        });
    }
    let last_ordinal: i64 = transaction
        .prepare_cached(
            "SELECT COALESCE(MAX(ordinal), 0) FROM orchestration_v2_projection_runs \
             WHERE thread_id = ?1",
        )?
        .query_row([thread_id], |row| row.get(0))?;
    let mut request = ordered(&[
        ("type", json!("provider-turn.steer")),
        ("providerSessionId", json!(session_id)),
        ("providerThreadId", provider_thread_id.clone()),
        ("providerTurnId", json!(provider_turn_id)),
        ("messageId", json!(message.message_id)),
    ]);
    if carries_selection {
        request.insert("modelSelection".into(), model_selection.clone());
    }
    request.insert(
        "steerFollowUpAfterRunOrdinal".into(),
        json!(last_ordinal.max(0)),
    );
    Ok(Ok(Plan {
        events,
        effects: vec![Effect {
            id: format!("effect:{command_id}:provider-turn.steer:{provider_turn_id}"),
            request: Value::Object(request),
        }],
        ..Plan::default()
    }))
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
    let dispatch = |cause: String| Ok(Err(Refusal::Dispatch(cause)));
    let Some(thread) = record(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_threads WHERE thread_id = ?1",
        &[thread_id],
    )?
    else {
        return Ok(Err(Refusal::Missing));
    };
    if !thread.get("archivedAt").is_none_or(Value::is_null)
        || !thread.get("deletedAt").is_none_or(Value::is_null)
    {
        return dispatch(format!("Thread {thread_id} is not active."));
    }
    let runs = control::runs(transaction, thread_id)?;
    let text = |run: &Map<String, Value>, key: &str| {
        run.get(key).and_then(Value::as_str).map(str::to_owned)
    };
    let Some(queued) = runs
        .iter()
        .find(|run| text(run, "id").as_deref() == Some(queued_run_id))
        .filter(|run| text(run, "status").as_deref() == Some("queued"))
    else {
        return dispatch(format!("Queued run {queued_run_id} is not queued."));
    };
    let queued_message = match text(queued, "userMessageId") {
        Some(id) => control::message(transaction, thread_id, &id)?,
        None => None,
    };
    let has_execution = ["rootNodeId", "activeAttemptId"]
        .iter()
        .all(|key| text(queued, key).is_some());
    let Some(queued_message) = queued_message.filter(|_| has_execution) else {
        return dispatch(format!(
            "Queued run {queued_run_id} is missing message or execution state."
        ));
    };
    if queued_message.contains_key("delegatedCompletion")
        || queued_message.contains_key("notification")
    {
        return dispatch("Automatic completion deliveries cannot be promoted to Steer.".to_owned());
    }
    if queued_message.contains_key("scheduledTaskId") {
        return Ok(Err(Refusal::NotApplied(
            "a scheduled task's prompt promoted to steer".to_owned(),
        )));
    }
    let model_selection = queued_selection(transaction, thread_id, &thread, queued)?;
    let target = runs
        .iter()
        .find(|run| text(run, "id").as_deref() == Some(target_run_id));
    let stored_text = |message: &Map<String, Value>| text(message, "text").unwrap_or_default();
    let stored_attachments = |message: &Map<String, Value>| {
        message
            .get("attachments")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    };
    let target_message = match target.and_then(|target| text(target, "userMessageId")) {
        Some(id) => control::message(transaction, thread_id, &id)?,
        None => None,
    };
    // Upstream stops the compaction and sends the message first.
    if target_message.as_ref().is_some_and(|message| {
        super::commands::is_compaction(&stored_text(message), &stored_attachments(message))
    }) {
        return Ok(Err(refused(
            "skipping a compaction to send a queued message",
        )));
    }
    if queued.get("freshContext") == Some(&json!(true)) {
        return dispatch(
            "A message that starts a fresh session can't steer the current turn.".to_owned(),
        );
    }
    if queued.contains_key("outputSchema") {
        return dispatch(
            "A message that asks for a result can't steer the current turn.".to_owned(),
        );
    }
    // A steered command replaces the turn's task, so promoting one only moves it first.
    if super::commands::is_slash_command(
        &stored_text(&queued_message),
        &stored_attachments(&queued_message),
    ) {
        let now = crate::threads::thread::iso(providers_now);
        return Ok(Ok(Plan {
            events: move_first(thread_id, &runs, queued, &now),
            ..Plan::default()
        }));
    }
    let status = target
        .and_then(|target| text(target, "status"))
        .unwrap_or_default();
    let turn_running = match target {
        Some(target) => turn_running(transaction, thread_id, target)?,
        None => false,
    };
    let stopped = stop_reached(transaction, thread_id, target_run_id)?;
    // A steer for a turn that has not started waits for it, and is delivered once it runs.
    if target.is_some()
        && (matches!(status.as_str(), "preparing" | "starting")
            || (status == "running" && !turn_running))
        && !stopped
    {
        let Some(facts) = facts.filter(|facts| facts.run_id == target_run_id) else {
            return Ok(Err(refused(
                "a steer whose run changed while it was decided",
            )));
        };
        let adapter_turns = match &facts.adapter_turns {
            Ok(turns) => turns,
            Err(error) => return dispatch(error.clone()),
        };
        if let Err(refusal) = steering_execution(adapter_turns, false) {
            return Ok(Err(refusal));
        }
        let now = crate::threads::thread::iso(providers_now);
        return Ok(Ok(Plan {
            events: vec![park_event(thread_id, queued, target_run_id, &now)],
            ..Plan::default()
        }));
    }
    let Some(target) = target else {
        return dispatch(format!("Target run {target_run_id} was not found."));
    };
    if status != "running" {
        return dispatch(format!(
            "Target run {target_run_id} is {status} and cannot be steered."
        ));
    }
    if stopped {
        return dispatch(format!(
            "Target run {target_run_id} is stopping and cannot be steered."
        ));
    }
    if !turn_running {
        return dispatch(format!(
            "No running provider turn found for active run {target_run_id}."
        ));
    }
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
    let now = crate::threads::thread::iso(providers_now);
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

/// A provider whose active steering takes no attachments restarts its turn for them.
pub fn attachments_need_restart(turns: &Value, attachments: &[Value]) -> bool {
    !attachments.is_empty() && turns["activeSteeringAcceptsAttachments"] == false
}

/// The queued run, parked until `target_run_id`'s turn runs (`steerWhenReadyRunId`).
pub fn park_event(
    thread_id: &str,
    queued: &Map<String, Value>,
    target_run_id: &str,
    now: &str,
) -> Event {
    let text = |key: &str| queued.get(key).and_then(Value::as_str).map(str::to_owned);
    Event {
        kind: "run.updated",
        thread_id: thread_id.to_owned(),
        run_id: text("id"),
        node_id: text("rootNodeId"),
        provider_instance_id: text("providerInstanceId"),
        occurred_at: now.to_owned(),
        payload: schemas::with(
            queued,
            &[("steerWhenReadyRunId", json!(target_run_id))],
            RUN,
        ),
        ..Event::default()
    }
}

/// The steers parked for the run whose attempt `attempt_id` is, in queue order.
fn parked_for(
    transaction: &Transaction<'_>,
    thread_id: &str,
    attempt_id: &str,
) -> rusqlite::Result<Option<(String, Vec<String>)>> {
    let runs = crate::threads::control::runs(transaction, thread_id)?;
    let text = |run: &Map<String, Value>, key: &str| {
        run.get(key).and_then(Value::as_str).map(str::to_owned)
    };
    let Some(run_id) = runs
        .iter()
        .find(|run| {
            text(run, "activeAttemptId").as_deref() == Some(attempt_id)
                && text(run, "status").as_deref() == Some("running")
        })
        .and_then(|run| text(run, "id"))
    else {
        return Ok(None);
    };
    let mut parked: Vec<&Map<String, Value>> = runs
        .iter()
        .filter(|run| {
            text(run, "status").as_deref() == Some("queued")
                && text(run, "steerWhenReadyRunId").as_deref() == Some(run_id.as_str())
        })
        .collect();
    // A stable sort, as upstream's.
    parked.sort_by_key(|run| {
        run.get("queuePosition")
            .and_then(Value::as_i64)
            .or_else(|| run.get("ordinal").and_then(Value::as_i64))
            .unwrap_or(0)
    });
    Ok(Some((
        run_id,
        parked.iter().filter_map(|run| text(run, "id")).collect(),
    )))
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
                db.read(|tx| parked_for(tx, &thread, &attempt))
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

/// The queued run first in the queue, and the others after it in their order
/// (`stopRunForQueuedCommand` without a run to stop).
fn move_first(
    thread_id: &str,
    runs: &[Map<String, Value>],
    first: &Map<String, Value>,
    now: &str,
) -> Vec<Event> {
    let position = |run: &Map<String, Value>| {
        let ordinal = run.get("ordinal").and_then(Value::as_i64).unwrap_or(0);
        (
            run.get("queuePosition")
                .and_then(Value::as_i64)
                .unwrap_or(ordinal),
            ordinal,
        )
    };
    let update = |run: &Map<String, Value>, queue_position: i64| {
        let text = |key: &str| run.get(key).and_then(Value::as_str).map(str::to_owned);
        Event {
            kind: "run.updated",
            thread_id: thread_id.to_owned(),
            run_id: text("id"),
            node_id: text("rootNodeId"),
            provider_instance_id: text("providerInstanceId"),
            occurred_at: now.to_owned(),
            payload: schemas::with(run, &[("queuePosition", json!(queue_position))], RUN),
            ..Event::default()
        }
    };
    let mut events = vec![update(first, 1)];
    let mut others: Vec<&Map<String, Value>> = runs
        .iter()
        .filter(|run| {
            run.get("status").and_then(Value::as_str) == Some("queued")
                && run.get("id") != first.get("id")
        })
        .collect();
    others.sort_by_key(|run| position(run));
    for (index, run) in others.into_iter().enumerate() {
        let queue_position = index as i64 + 2;
        if run.get("queuePosition").and_then(Value::as_i64) != Some(queue_position) {
            events.push(update(run, queue_position));
        }
    }
    events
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
