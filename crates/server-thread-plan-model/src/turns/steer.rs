//! Steering decisions without I/O (`decideSteeringExecution`, `planSelectionTransition` and
//! whether attachments force an interrupt-restart), and what a steer into a running turn writes
//! of the rows `tern-server-threads`' `turns::steer` reads for it: the run it goes into, the
//! events and effect of a restart or an active steer (`dispatchSteerIntoRun`), what promoting a
//! queued message to steer checks and parks (`dispatchQueuedMessagePromoteToSteer`), and the
//! steers parked for a run whose turn now runs (`deliverDeferredSteers`).

use serde_json::{Map, Value, json};
use tern_server_projection_model::composer_context;
use tern_server_projection_model::thread::Thread;

use super::commands::{is_compaction, is_slash_command};
use super::intake::{item_with_sender, message_with_sender};
use super::schemas::{self, RUN, ordered};
use super::selection::selections_equal;
use crate::threads::control::is_active;
use crate::threads::plan::{Effect, Event, Plan, Refusal};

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
    if selections_equal(current, model_selection) {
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

/// A provider whose active steering takes no attachments restarts its turn for them.
pub fn attachments_need_restart(turns: &Value, attachments: &[Value]) -> bool {
    !attachments.is_empty() && turns["activeSteeringAcceptsAttachments"] == false
}

fn text<'a>(record: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    record.get(key).and_then(Value::as_str)
}

/// `queuedRunModelSelection`: a queued message that follows the thread runs on the thread's
/// selection, any other on its run's. `message` is the queued run's stored message, if any.
pub fn queued_selection(
    message: Option<&Map<String, Value>>,
    thread: &Map<String, Value>,
    queued: &Map<String, Value>,
) -> Value {
    let follows =
        message.is_some_and(|message| message.get("followsThreadSelection") == Some(&json!(true)));
    let from = if follows { thread } else { queued };
    from.get("modelSelection").cloned().unwrap_or(Value::Null)
}

/// The run a steer goes into: `target_run_id`, or the thread's active run without one.
pub fn steered_run<'a>(
    runs: &'a [Map<String, Value>],
    target_run_id: Option<&str>,
) -> Option<&'a Map<String, Value>> {
    match target_run_id {
        Some(target) => runs.iter().find(|run| text(run, "id") == Some(target)),
        None => runs.iter().find(|run| is_active(run)),
    }
}

/// Whether the adapter plans the steer's change of model: only a turn running on a session is
/// steered, and only on its own instance, so only then and only when the selection changes.
pub fn plans_transition(current: &Value, target: &Value, on_session: bool) -> bool {
    on_session
        && current["instanceId"] == target["instanceId"]
        && !selections_equal(current, target)
}

fn thread_selection_event(
    kind: &'static str,
    mut thread: Thread,
    thread_id: &str,
    model_selection: &Value,
    now: &str,
) -> Result<Event, Refusal> {
    thread.set("providerInstanceId", model_selection["instanceId"].clone());
    thread.set("modelSelection", model_selection.clone());
    thread.set("updatedAt", json!(now));
    let Ok(payload) = thread.encode() else {
        return Err(refused("a thread Rust cannot write exactly"));
    };
    Ok(Event {
        kind,
        thread_id: thread_id.to_owned(),
        provider_instance_id: model_selection["instanceId"].as_str().map(str::to_owned),
        occurred_at: now.to_owned(),
        thread: Some(payload.clone()),
        payload,
        ..Event::default()
    })
}

/// `thread.model-selection-updated` for a steer that changes the model.
pub fn selection_event(
    thread: Thread,
    thread_id: &str,
    model_selection: &Value,
    now: &str,
) -> Result<Event, Refusal> {
    thread_selection_event(
        "thread.model-selection-updated",
        thread,
        thread_id,
        model_selection,
        now,
    )
}

/// The message a steer sends, as the steer records it.
#[derive(Debug, Clone, Copy)]
pub struct Sent<'a> {
    pub message_id: &'a str,
    pub text: &'a str,
    pub attachments: &'a [Value],
    pub created_by: &'a str,
    pub creation_source: &'a str,
    pub scheduled_task_id: Option<&'a str>,
    pub delegated_completion: Option<&'a Value>,
    pub notification: Option<&'a Value>,
    pub sender_thread_id: Option<&'a str>,
    pub context: Option<&'a Value>,
    /// The id of its turn item (`ids::message_item`).
    pub item_id: &'a str,
}

/// Where the steer's message is recorded: on `node_id` of `run_id`, in `provider_thread_id`'s
/// `provider_turn_id`.
struct Place<'a> {
    thread_id: &'a str,
    run_id: &'a str,
    node_id: &'a str,
    provider_thread_id: &'a Value,
    provider_turn_id: Value,
}

/// `appendSteeringMessage`: the steer's message and its turn item.
fn steering_records(
    place: Place<'_>,
    message: Sent<'_>,
    intent: &str,
    item_ordinal: i64,
    model_switch: Value,
    now: &str,
) -> (Map<String, Value>, Map<String, Value>) {
    let Place {
        thread_id,
        run_id,
        node_id,
        provider_thread_id,
        provider_turn_id,
    } = place;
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
    if let Some(task) = message.scheduled_task_id {
        stored.shift_insert(2, "scheduledTaskId".into(), json!(task));
    }
    if let Some(completion) = message.delegated_completion {
        stored.insert("delegatedCompletion".into(), completion.clone());
    }
    if let Some(notification) = message.notification {
        stored.shift_insert(0, "notification".into(), notification.clone());
    }
    let mut item = ordered(&[
        ("id", json!(message.item_id)),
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
    if let Some(task) = message.scheduled_task_id {
        item.shift_insert(2, "scheduledTaskId".into(), json!(task));
    }
    let sender = message.sender_thread_id.map(|sender| json!(sender));
    message_with_sender(&mut stored, sender.as_ref());
    item_with_sender(&mut item, sender.as_ref());
    composer_context::insert(&mut stored, message.context);
    composer_context::insert(&mut item, message.context);
    if !model_switch.is_null() {
        item.insert("modelSwitch".into(), model_switch);
    }
    (stored, item)
}

/// The steered run's provider thread and its session, or why the steer is refused.
pub fn steered_session(
    provider_thread: Option<Map<String, Value>>,
) -> Result<(Map<String, Value>, String), Refusal> {
    let Some(provider_thread) = provider_thread else {
        return Err(refused("a steer into a run without its provider thread"));
    };
    let Some(session_id) = text(&provider_thread, "providerSessionId").map(str::to_owned) else {
        return Err(refused(
            "a steer into a run whose provider thread has no session",
        ));
    };
    Ok((provider_thread, session_id))
}

/// What both steers read of the steered run's provider turn.
pub struct Steered<'a> {
    pub thread_id: &'a str,
    pub command_id: &'a str,
    pub message: Sent<'a>,
    /// The steered run.
    pub target: &'a Map<String, Value>,
    pub model_selection: &'a Value,
    pub provider_thread_id: &'a Value,
    pub session_id: &'a str,
    pub provider_turn_id: &'a str,
    /// `getNextTurnItemOrdinal`; the write gives it its place in the run's range.
    pub item_ordinal: i64,
    /// The steer's `inputIntent`: `steer`, or `promoted_queued_to_steer`.
    pub intent: &'a str,
    pub now: &'a str,
}

/// What a restart steer reads on top of `Steered`: the run's next attempt with its ids, and the
/// attempt and root node it supersedes.
pub struct Restarted<'a> {
    pub cwd: &'a str,
    /// `modelSwitchSince`, measured before the restart.
    pub model_switch: Value,
    /// `thread.model-selection-updated`, for a steer that changes the run's model.
    pub selection_event: Option<Event>,
    pub attempt_ordinal: i64,
    /// `ids::run_attempt` and `ids::root_node_attempt` of the next attempt.
    pub next_attempt_id: &'a str,
    pub next_root_id: &'a str,
    /// `ids::root_scope` of the thread.
    pub scope_id: &'a str,
    pub current_attempt: Option<Map<String, Value>>,
    pub current_root: Option<Map<String, Value>>,
}

/// The restart's events and its `provider-turn.restart` effect, after `events` (the thread's
/// first visit, when it had none): the run's attempt is superseded and its root node
/// interrupted, and the run starts again on a new attempt and root node with the message.
pub fn restart(steered: Steered<'_>, restarted: Restarted<'_>, mut events: Vec<Event>) -> Plan {
    let Steered {
        thread_id,
        command_id,
        message,
        target,
        model_selection,
        provider_thread_id,
        session_id,
        provider_turn_id,
        item_ordinal,
        intent,
        now,
    } = steered;
    let Restarted {
        cwd,
        model_switch,
        selection_event,
        attempt_ordinal,
        next_attempt_id,
        next_root_id,
        scope_id,
        current_attempt,
        current_root,
    } = restarted;
    let field = |key: &str| text(target, key).unwrap_or_default();
    let (run_id, root_node_id, attempt_id, instance) = (
        field("id"),
        field("rootNodeId"),
        field("activeAttemptId"),
        field("providerInstanceId"),
    );
    let event = |kind: &'static str, node: &str, payload: Map<String, Value>| Event {
        kind,
        thread_id: thread_id.to_owned(),
        run_id: Some(run_id.to_owned()),
        node_id: Some(node.to_owned()),
        provider_instance_id: Some(instance.to_owned()),
        occurred_at: now.to_owned(),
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
            root_node_id,
            with(
                attempt,
                &[("status", json!("superseded")), ("completedAt", json!(now))],
            ),
        ));
    }
    if let Some(node) = &current_root {
        events.push(event(
            "node.updated",
            root_node_id,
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
        next_root_id,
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
        next_root_id,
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
        next_root_id,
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
        next_root_id,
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
        Place {
            thread_id,
            run_id,
            node_id: next_root_id,
            provider_thread_id,
            provider_turn_id: Value::Null,
        },
        message,
        intent,
        item_ordinal,
        model_switch,
        now,
    );
    events.push(event("message.updated", next_root_id, stored));
    events.push(event("turn-item.updated", next_root_id, item));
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
    Plan {
        events,
        effects,
        ..Plan::default()
    }
}

/// Whether an active steer carries the picker's selection: a user's does, an automatic
/// message's notice does not.
pub fn carries_selection(message: &Sent<'_>) -> bool {
    message.notification.is_none()
}

/// The thread's switch to the selection an active steer carries, when it differs:
/// `thread.provider-switched` for another instance, else `thread.model-selection-updated`.
pub fn active_selection_event(
    thread: Thread,
    thread_id: &str,
    model_selection: &Value,
    now: &str,
) -> Result<Option<Event>, Refusal> {
    let current = thread.get("modelSelection").cloned().unwrap_or(Value::Null);
    let instance_changed = thread.provider_instance_id() != model_selection["instanceId"].as_str();
    if !instance_changed && selections_equal(&current, model_selection) {
        return Ok(None);
    }
    let kind = if instance_changed {
        "thread.provider-switched"
    } else {
        "thread.model-selection-updated"
    };
    thread_selection_event(kind, thread, thread_id, model_selection, now).map(Some)
}

/// The `active_steering` branch of `dispatchSteerIntoRun`: the message joins the running turn's
/// root node after `events`, and `provider-turn.steer` hands it to the provider, with the
/// picker's selection when it carries one, to follow up after `last_ordinal`, the thread's
/// latest run.
pub fn active(steered: Steered<'_>, mut events: Vec<Event>, last_ordinal: i64) -> Plan {
    let Steered {
        thread_id,
        command_id,
        message,
        target,
        model_selection,
        provider_thread_id,
        session_id,
        provider_turn_id,
        item_ordinal,
        intent,
        now,
    } = steered;
    let field = |key: &str| text(target, key).unwrap_or_default();
    let (run_id, root_node_id, instance) = (
        field("id"),
        field("rootNodeId"),
        field("providerInstanceId"),
    );
    let (stored, item) = steering_records(
        Place {
            thread_id,
            run_id,
            node_id: root_node_id,
            provider_thread_id,
            provider_turn_id: json!(provider_turn_id),
        },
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
    let mut request = ordered(&[
        ("type", json!("provider-turn.steer")),
        ("providerSessionId", json!(session_id)),
        ("providerThreadId", provider_thread_id.clone()),
        ("providerTurnId", json!(provider_turn_id)),
        ("messageId", json!(message.message_id)),
    ]);
    if carries_selection(&message) {
        request.insert("modelSelection".into(), model_selection.clone());
    }
    request.insert(
        "steerFollowUpAfterRunOrdinal".into(),
        json!(last_ordinal.max(0)),
    );
    Plan {
        events,
        effects: vec![Effect {
            id: format!("effect:{command_id}:provider-turn.steer:{provider_turn_id}"),
            request: Value::Object(request),
        }],
        ..Plan::default()
    }
}

fn dispatch(cause: String) -> Refusal {
    Refusal::Dispatch(cause)
}

/// Whether a promotion may look at the thread's runs: only an active thread's queue steers.
pub fn promotable(thread: &Map<String, Value>, thread_id: &str) -> Result<(), Refusal> {
    if !thread.get("archivedAt").is_none_or(Value::is_null)
        || !thread.get("deletedAt").is_none_or(Value::is_null)
    {
        return Err(dispatch(format!("Thread {thread_id} is not active.")));
    }
    Ok(())
}

/// The queued run a promotion takes, while it is still queued.
pub fn promoted_run<'a>(
    runs: &'a [Map<String, Value>],
    queued_run_id: &str,
) -> Result<&'a Map<String, Value>, Refusal> {
    runs.iter()
        .find(|run| text(run, "id") == Some(queued_run_id))
        .filter(|run| text(run, "status") == Some("queued"))
        .ok_or_else(|| dispatch(format!("Queued run {queued_run_id} is not queued.")))
}

/// The queued run's stored message, which a promotion steers with: a run with its execution
/// state and a message someone sent, not an automatic delivery or a scheduled task's prompt.
pub fn promoted_message(
    queued_run_id: &str,
    queued: &Map<String, Value>,
    queued_message: Option<Map<String, Value>>,
) -> Result<Map<String, Value>, Refusal> {
    let has_execution = ["rootNodeId", "activeAttemptId"]
        .iter()
        .all(|key| text(queued, key).is_some());
    let Some(queued_message) = queued_message.filter(|_| has_execution) else {
        return Err(dispatch(format!(
            "Queued run {queued_run_id} is missing message or execution state."
        )));
    };
    if queued_message.contains_key("delegatedCompletion")
        || queued_message.contains_key("notification")
    {
        return Err(dispatch(
            "Automatic completion deliveries cannot be promoted to Steer.".to_owned(),
        ));
    }
    if queued_message.contains_key("scheduledTaskId") {
        return Err(refused("a scheduled task's prompt promoted to steer"));
    }
    Ok(queued_message)
}

fn stored_text(message: &Map<String, Value>) -> &str {
    text(message, "text").unwrap_or_default()
}

fn stored_attachments(message: &Map<String, Value>) -> Vec<Value> {
    message
        .get("attachments")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

/// What a promotion makes of the queued message before the target turn is looked at: refused
/// while the target runs a compaction or when the message starts a fresh session or asks for a
/// result, and a command only moves first in the queue (`Some`), since a steered command
/// replaces the turn's task. `None` goes on to steer.
pub fn promoted_shape(
    thread_id: &str,
    runs: &[Map<String, Value>],
    queued: &Map<String, Value>,
    queued_message: &Map<String, Value>,
    target_message: Option<&Map<String, Value>>,
    now: &str,
) -> Result<Option<Plan>, Refusal> {
    // Upstream stops the compaction and sends the message first.
    if target_message
        .is_some_and(|message| is_compaction(stored_text(message), &stored_attachments(message)))
    {
        return Err(refused("skipping a compaction to send a queued message"));
    }
    if queued.get("freshContext") == Some(&json!(true)) {
        return Err(dispatch(
            "A message that starts a fresh session can't steer the current turn.".to_owned(),
        ));
    }
    if queued.contains_key("outputSchema") {
        return Err(dispatch(
            "A message that asks for a result can't steer the current turn.".to_owned(),
        ));
    }
    if is_slash_command(
        stored_text(queued_message),
        &stored_attachments(queued_message),
    ) {
        return Ok(Some(Plan {
            events: move_first(thread_id, runs, queued, now),
            ..Plan::default()
        }));
    }
    Ok(None)
}

/// The target turn as a promotion finds it.
pub struct Turn<'a> {
    pub target: Option<&'a Map<String, Value>>,
    pub target_run_id: &'a str,
    /// Whether the target run's attempt has a running provider turn.
    pub turn_running: bool,
    /// `stopReachedRun`: Stop asked the target run to stop.
    pub stopped: bool,
}

/// Whether the promotion waits for the target's turn: a steer for a turn that has not started
/// is parked and delivered once it runs, unless Stop reached the run.
pub fn waits_for_turn(turn: &Turn<'_>) -> bool {
    let status = turn
        .target
        .and_then(|target| text(target, "status"))
        .unwrap_or_default();
    turn.target.is_some()
        && (matches!(status, "preparing" | "starting")
            || (status == "running" && !turn.turn_running))
        && !turn.stopped
}

/// The parked promotion: refused when the run changed while it was decided or the adapter
/// cannot steer, else the queued run waits for the target (`steerWhenReadyRunId`).
pub fn park(
    thread_id: &str,
    queued: &Map<String, Value>,
    target_run_id: &str,
    facts: Option<&Facts>,
    now: &str,
) -> Result<Plan, Refusal> {
    let Some(facts) = facts.filter(|facts| facts.run_id == target_run_id) else {
        return Err(refused("a steer whose run changed while it was decided"));
    };
    let adapter_turns = facts
        .adapter_turns
        .as_ref()
        .map_err(|error| dispatch(error.clone()))?;
    steering_execution(adapter_turns, false)?;
    Ok(Plan {
        events: vec![park_event(thread_id, queued, target_run_id, now)],
        ..Plan::default()
    })
}

/// The target a promotion steers now: one that exists, runs a provider turn, and Stop did not
/// reach.
pub fn steered_target<'a>(turn: &Turn<'a>) -> Result<&'a Map<String, Value>, Refusal> {
    let target_run_id = turn.target_run_id;
    let Some(target) = turn.target else {
        return Err(dispatch(format!(
            "Target run {target_run_id} was not found."
        )));
    };
    let status = text(target, "status").unwrap_or_default();
    if status != "running" {
        return Err(dispatch(format!(
            "Target run {target_run_id} is {status} and cannot be steered."
        )));
    }
    if turn.stopped {
        return Err(dispatch(format!(
            "Target run {target_run_id} is stopping and cannot be steered."
        )));
    }
    if !turn.turn_running {
        return Err(dispatch(format!(
            "No running provider turn found for active run {target_run_id}."
        )));
    }
    Ok(target)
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

/// The running run whose attempt `attempt_id` is, with the steers parked for it in queue order
/// (a stable sort, as upstream's).
pub fn parked_for(runs: &[Map<String, Value>], attempt_id: &str) -> Option<(String, Vec<String>)> {
    let run_id = runs
        .iter()
        .find(|run| {
            text(run, "activeAttemptId") == Some(attempt_id)
                && text(run, "status") == Some("running")
        })
        .and_then(|run| text(run, "id"))?;
    let mut parked: Vec<&Map<String, Value>> = runs
        .iter()
        .filter(|run| {
            text(run, "status") == Some("queued")
                && text(run, "steerWhenReadyRunId") == Some(run_id)
        })
        .collect();
    parked.sort_by_key(|run| {
        run.get("queuePosition")
            .and_then(Value::as_i64)
            .or_else(|| run.get("ordinal").and_then(Value::as_i64))
            .unwrap_or(0)
    });
    Some((
        run_id.to_owned(),
        parked
            .iter()
            .filter_map(|run| text(run, "id").map(str::to_owned))
            .collect(),
    ))
}

/// The queued run first in the queue, and the others after it in their order
/// (`stopRunForQueuedCommand` without a run to stop).
pub fn move_first(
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
