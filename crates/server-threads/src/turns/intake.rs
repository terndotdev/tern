//! `thread.create` and `message.dispatch` as `Orchestrator.ts` decides them
//! (`dispatchThreadCreate`, `dispatchMessage`): the events a command commits and the
//! `provider-turn.start` effect that starts its run.
//!
//! Own mode applies the message a user sends, the one tern's composer sends, with the attachments
//! claiming gave it (`crate::assets::claims`): to an idle thread it starts a run, and to a
//! thread with a run under way it queues behind it, releasing a held queue. Everything else the
//! decider handles (steered turns, continuations, wakes, model and provider switches, settled or
//! snoozed threads, slash commands, worktrees) is refused with an answer that names it, before
//! anything is written.

use rusqlite::{OptionalExtension, Transaction};
use serde_json::{Map, Value, json};

use super::ids;
use super::schemas::{self, ordered};
use crate::threads::control;
use crate::threads::decide::{Effect, Event, Plan, Refusal};
use crate::threads::thread::{self, Thread, iso};
use tern_server_wire::schema::js_trim;

/// `thread.create`, with the fields own mode applies.
#[derive(Debug, Clone, PartialEq)]
pub struct Create {
    pub project_id: String,
    pub title: String,
    pub title_renamed: Option<bool>,
    pub model_selection: Value,
    pub runtime_mode: String,
    pub interaction_mode: String,
    pub branch: Value,
    pub worktree_path: Value,
    pub created_by: String,
    pub creation_source: String,
    /// `toolOverrides`: an agent's launch hands the new thread its caller's tools.
    pub tool_overrides: Option<Value>,
    pub link_origin: Option<Value>,
}

/// `DispatchModeLimit`: the modes of the agent a command is sent for, which the thread it
/// changes and the turn it steers may not exceed.
#[derive(Debug, Clone, PartialEq)]
pub struct Limit {
    pub runtime_mode: String,
    pub interaction_mode: String,
}

/// `isRuntimeModeAbove`: the runtime modes from the least to the most access.
fn runtime_rank(mode: &str) -> usize {
    RUNTIME_MODES
        .iter()
        .position(|known| *known == mode)
        .unwrap_or(0)
}

impl Limit {
    /// `exceededDispatchModeLimit`: which of `modes` is above the limit.
    pub fn exceeded(&self, runtime_mode: &str, interaction_mode: &str) -> Option<&'static str> {
        let interaction = |mode: &str| usize::from(mode != "plan");
        if runtime_rank(runtime_mode) > runtime_rank(&self.runtime_mode) {
            Some("runtime")
        } else if interaction(interaction_mode) > interaction(&self.interaction_mode) {
            Some("interaction")
        } else {
            None
        }
    }

    /// `OrchestratorThreadAboveModeLimitError` for a thread in `modes`, when they are above it.
    pub fn refusal(
        &self,
        thread_id: &str,
        runtime_mode: &str,
        interaction_mode: &str,
    ) -> Option<Refusal> {
        let mode = self.exceeded(runtime_mode, interaction_mode)?;
        Some(Refusal::Caused {
            name: "OrchestratorThreadAboveModeLimitError",
            message: format!(
                "Thread {thread_id} now runs in {runtime_mode}/{interaction_mode} mode, above what \
                 this caller may change."
            ),
            cause: json!({
                "threadId": thread_id,
                "mode": mode,
                "runtimeMode": runtime_mode,
                "interactionMode": interaction_mode,
            }),
        })
    }

    /// `limitForbidsParkedSteer`: only a caller allowed any turn may park a steer.
    pub fn forbids_parked_steer(&self) -> bool {
        self.exceeded("full-access", "default").is_some()
    }
}

/// The `delegatedCompletion` a wake stores, and its text: each task's result
/// (`delegatedCompletionWakeDetail`), or why it is not dispatchable.
fn delegated_completion(
    transaction: &Transaction<'_>,
    thread_id: &str,
    message: &Message,
    requested: &Value,
) -> rusqlite::Result<Result<(Value, String), Refusal>> {
    use crate::threads::delegation::completion;
    if message.created_by != "agent" || message.creation_source != "server" || !message.queue {
        return Ok(Err(Refusal::Dispatch(
            "Delegated completion delivery must be a server-created queued message.".to_owned(),
        )));
    }
    let parent_run = control::runs(transaction, thread_id)?
        .into_iter()
        .find(|run| run.get("id") == requested.get("parentRunId"));
    let cohort = parent_run
        .as_ref()
        .and_then(|run| run.get("delegatedCompletion"))
        .cloned()
        .unwrap_or_default();
    let delivery = &cohort["delivery"];
    if cohort["disposition"] != "open"
        || !delivery.is_object()
        || delivery["generation"] != requested["generation"]
        || delivery["messageId"].as_str() != Some(message.message_id.as_str())
        || control::message(transaction, thread_id, &message.message_id)?.is_some()
    {
        return Ok(Err(Refusal::Dispatch(
            "Delegated completion delivery is no longer dispatchable.".to_owned(),
        )));
    }
    let task_ids: Vec<String> = delivery["taskIds"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|id| id.as_str().map(str::to_owned))
        .collect();
    let tasks = completion::tasks_of(transaction, thread_id)?;
    Ok(Ok((
        json!({
            "parentRunId": requested["parentRunId"],
            "generation": delivery["generation"],
            "taskIds": task_ids,
        }),
        completion::wake_detail(&task_ids, &tasks),
    )))
}

/// `message.dispatch`, with the fields own mode applies.
#[derive(Debug, Clone, PartialEq)]
pub struct Message {
    pub message_id: String,
    pub text: String,
    /// As `ChatAttachment` decodes them; claiming gives pending uploads the thread's ids.
    pub attachments: Vec<Value>,
    /// `context`: the records behind the text's context links, as `OrchestrationMessageContext`
    /// encodes them (`composer_context`).
    pub context: Option<Value>,
    pub created_by: String,
    pub creation_source: String,
    /// `defer_start`'s workspace strategy: the run waits in `preparing` until its workspace is
    /// ready (`threads::launch`).
    pub prepare: Option<Value>,
    /// `titleSeed`: the launch's title, which the thread keeps while one is generated.
    pub title_seed: Option<String>,
    /// `dispatchMode` is `queue_after_active`.
    pub queue: bool,
    /// `deliveryIntent`: how the message joins a run under way.
    pub delivery_intent: Option<String>,
    /// `notification`: what an automatic message's turn item shows in its place.
    pub notification: Option<Value>,
    /// `delegatedCompletion`: the wake that reports delegated tasks' results to the run that
    /// delegated them (`threads::delegation::completion`).
    pub delegated_completion: Option<Value>,
    /// `restartContinuationOfRunId`: the run a restart cut short that the message continues.
    pub restart_continuation_of: Option<String>,
    /// `manualContinuationOfRunId`: the run a usage limit or Stop ended that the message resumes
    /// (`super::manual`).
    pub manual_continuation_of: Option<String>,
    /// `usageLimitContinuationOfRunId`: the failed limited run that the recovery worker resumes.
    pub usage_limit_continuation_of: Option<String>,
    /// `usageLimitRecoveryRequestId`: the `limitRecovery.requestId` stamped when armed.
    pub usage_limit_recovery_request_id: Option<String>,
    /// The handoff a message after a provider switch carries, prepared before it is decided.
    pub switch: Option<super::switch::Prepared>,
    /// The handoff a fork's first message carries, prepared before it is decided.
    pub fork: Option<super::fork::Prepared>,
    /// The transcript a message to an imported thread carries, prepared before it is decided.
    pub import: Option<super::imported::Prepared>,
    /// `freshContext`: the run starts a new native conversation.
    pub fresh_context: bool,
    /// `scheduledTaskId`: the scheduled task that sent it.
    pub scheduled_task_id: Option<String>,
    /// `explicitQueue`: it was asked to queue, so an agent's later send may pass it.
    pub explicit_queue: bool,
    /// What a steer needs from the provider, asked before the message is decided.
    pub steer: Option<super::steer::Facts>,
    /// `senderThreadId`: the thread whose agent sent it.
    pub sender_thread_id: Option<String>,
    /// An explicit `steer_active` (`false`) or `restart_active` (`true`) dispatch mode, with its
    /// target run, which only agents send.
    pub explicit_steer: Option<(bool, String)>,
    /// The modes of the agent it is sent for.
    pub limit: Option<Limit>,
}

/// Puts `key` after the last of `after` the object has, or at its end: the schema's order for an
/// optional field.
pub(crate) fn insert_after(
    object: &mut Map<String, Value>,
    after: &[&str],
    key: &str,
    value: Value,
) {
    let at = after
        .iter()
        .rev()
        .find_map(|known| object.keys().position(|present| present == known))
        .map_or(object.len(), |at| at + 1);
    object.shift_insert(at, key.to_owned(), value);
}

/// A stored message with its `senderThreadId`, where `OrchestrationV2ConversationMessage` puts
/// it.
pub(crate) fn message_with_sender(message: &mut Map<String, Value>, sender: Option<&Value>) {
    if let Some(sender) = sender.filter(|sender| sender.is_string()) {
        insert_after(
            message,
            &[
                "creationSource",
                "scheduledTaskId",
                "followsThreadSelection",
            ],
            "senderThreadId",
            sender.clone(),
        );
    }
}

/// A user message's turn item with its `senderThreadId`, where the schema puts it.
pub(crate) fn item_with_sender(item: &mut Map<String, Value>, sender: Option<&Value>) {
    if let Some(sender) = sender.filter(|sender| sender.is_string()) {
        insert_after(
            item,
            &["messageId", "scheduledTaskId"],
            "senderThreadId",
            sender.clone(),
        );
    }
}

/// Why a fresh run detaches the session it leaves.
const FRESH_CONTEXT_DETACH_REASON: &str = "Started a fresh session.";

/// `WORKSPACE_PREPARATION_INPUT`: the command a preparing run shows.
pub const WORKSPACE_PREPARATION_INPUT: &str = "Preparing workspace";

/// Why a command's input is not applied: `None` for one the schema refuses, else what own mode
/// does not apply.
pub type Undecoded = Option<String>;

const ACTORS: &[&str] = &["user", "agent", "system"];
const SOURCES: &[&str] = &["web", "mobile", "mcp", "provider", "server"];
const RUNTIME_MODES: &[&str] = &[
    "approval-required",
    "auto-accept-edits",
    "auto",
    "full-access",
];
const INTERACTION_MODES: &[&str] = &["default", "plan"];

/// How a message with a delivery intent joins the thread's active run.
enum Steer {
    /// It queues behind the run.
    Queue,
    /// It queues, parked until the run's turn runs (`steerWhenReadyRunId`).
    Park,
    /// It steers the run's turn, into it as it runs or by restarting it with itself as the
    /// input.
    Restart {
        selection_changed: bool,
        policy: super::steer::Policy,
    },
}

#[derive(PartialEq)]
enum Mode {
    Queue,
    Steer,
    Restart,
}

/// `providerSwitchWaitsForTurn`.
fn waits_for_turn(turns: &Value) -> bool {
    turns["supportsQueuedMessages"] == true
        && !(turns["supportsInterrupt"] == true
            && turns["supportsSteeringByInterruptRestart"] == true)
}

/// `resolveDeliveryIntent`, `resolveMessageDispatchIntent`, and the steer branches of
/// `dispatchMessage` and `dispatchSteerIntoRun`, for a user's message to the active `run`.
///
/// `intent` is the message's delivery intent, or `queue` for a report an agent queued from
/// another thread (`queued_report`): tern's own rule, not upstream's. Such a report reaches a turn
/// that runs and takes a steer without stopping, as the turn may be the one waiting for it; it
/// queues anywhere else, as asked.
fn steer_mode(
    transaction: &Transaction<'_>,
    thread_id: &str,
    message: &Message,
    intent: &str,
    run: &Map<String, Value>,
    model_selection: &Value,
) -> rusqlite::Result<Result<Steer, Refusal>> {
    use super::steer::{selection_change, steering_execution};
    let text = |key: &str| run.get(key).and_then(Value::as_str).unwrap_or_default();
    let (run_id, status) = (text("id"), text("status"));
    let turn_running = super::steer::turn_running(transaction, thread_id, run)?;
    let session_turns = session_turn_capabilities(transaction, run)?;
    let mut mode = match intent {
        "steer" => Mode::Steer,
        "restart" => Mode::Restart,
        // A run is active before its provider turn starts and after it finishes.
        _ if matches!(status, "preparing" | "starting") || !turn_running => Mode::Queue,
        _ if session_turns["supportsActiveSteering"] == true => Mode::Steer,
        // A queued report never stops the turn it would join.
        "queue" => Mode::Queue,
        _ if session_turns["supportsQueuedMessages"] == true => Mode::Queue,
        _ if session_turns["supportsSteeringByInterruptRestart"] == true => Mode::Restart,
        _ => Mode::Queue,
    };
    // Compaction and sign-out cannot take a steer, and a provider that can neither steer nor
    // restart its turn takes the message after the turn.
    let target_message = match run.get("userMessageId").and_then(Value::as_str) {
        Some(id) => control::message(transaction, thread_id, id)?,
        None => None,
    };
    let target_refusal = target_message.as_ref().and_then(|stored| {
        super::commands::target_refusal(
            stored
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or_default(),
            stored
                .get("attachments")
                .and_then(Value::as_array)
                .map_or(&[][..], Vec::as_slice),
        )
    });
    if mode == Mode::Steer
        && (target_refusal.is_some()
            || (session_turns.is_object()
                && session_turns["supportsActiveSteering"] != true
                && waits_for_turn(&session_turns)))
    {
        mode = Mode::Queue;
    }
    // A provider runs a steered command in place of the turn's task, so commands wait.
    if mode == Mode::Steer && super::commands::is_slash_command(&message.text, &message.attachments)
    {
        mode = Mode::Queue;
    }
    // Files the running turn cannot take as it runs would restart it, which a report must not.
    if intent == "queue"
        && mode == Mode::Steer
        && super::steer::attachments_need_restart(&session_turns, &message.attachments)
    {
        mode = Mode::Queue;
    }
    // A turn that already ended takes the message as a new turn.
    if mode != Mode::Queue && matches!(status, "running" | "waiting") {
        let latest: Option<String> = transaction
            .prepare_cached(
                "SELECT status FROM orchestration_v2_projection_provider_turns \
                 WHERE thread_id = ?1 AND run_attempt_id = ?2 \
                   AND json_extract(payload_json, '$.nodeId') = ?3 \
                 ORDER BY ordinal DESC LIMIT 1",
            )?
            .query_row(
                [thread_id, text("activeAttemptId"), text("rootNodeId")],
                |row| row.get(0),
            )
            .optional()?;
        if latest.as_deref().is_some_and(|turn| {
            turn == "completed" || (mode == Mode::Restart && turn != "pending" && turn != "running")
        }) {
            mode = Mode::Queue;
        }
    }
    // Stop leaves the run running until its provider stops: a plain send queues behind it, and
    // so does an explicit restart, which has only its start left.
    let stopped = super::steer::stop_reached(transaction, thread_id, run_id)?;
    if stopped && (matches!(intent, "auto" | "queue") || mode == Mode::Restart) {
        mode = Mode::Queue;
    }
    // An agent's automatic send must not overtake its own earlier message still queued, or the
    // agent receives them out of send order. A message it explicitly queued is no such barrier
    // to an automatic send, but is to a queued report, which keeps every earlier message it
    // queued, held or not, ahead of it.
    if matches!(intent, "auto" | "queue")
        && message.created_by == "agent"
        && mode != Mode::Queue
        && own_message_queued(
            transaction,
            thread_id,
            message.sender_thread_id.as_deref(),
            intent == "queue",
        )?
    {
        mode = Mode::Queue;
    }
    let maintenance = super::commands::is_maintenance(&message.text, &message.attachments);
    if mode == Mode::Restart
        && !maintenance
        && target_refusal.is_none()
        && status == "running"
        && session_turns["supportsInterrupt"] == true
        && session_turns["supportsQueuedMessages"] == true
        && session_turns["supportsSteeringByInterruptRestart"] != true
    {
        return Ok(Err(not_applied(
            "a restart that stops the provider's turn and runs the message next",
        )));
    }
    let parks = mode == Mode::Steer
        && (matches!(status, "preparing" | "starting") || (status == "running" && !turn_running))
        && !stopped;
    // A parked steer is delivered later, without the caller's limit, so only a caller allowed
    // any turn may park one; such a caller's message waits for its own turn instead.
    if parks
        && message
            .limit
            .as_ref()
            .is_some_and(Limit::forbids_parked_steer)
    {
        return Ok(Ok(Steer::Queue));
    }
    if parks {
        let Some(facts) = message
            .steer
            .as_ref()
            .filter(|facts| facts.run_id == run_id)
        else {
            return Ok(Err(not_applied(
                "a steer whose run changed while it was decided",
            )));
        };
        let adapter_turns = match &facts.adapter_turns {
            Ok(turns) => turns,
            Err(error) => return Ok(Err(Refusal::Dispatch(error.clone()))),
        };
        if let Err(refusal) = steering_execution(adapter_turns, false) {
            return Ok(Err(refusal));
        }
        if let Some(cause) = super::commands::steering_refusal(&message.text, &message.attachments)
        {
            return Ok(Err(Refusal::Dispatch(cause.to_owned())));
        }
        return Ok(Ok(Steer::Park));
    }
    if mode == Mode::Queue {
        return Ok(Ok(Steer::Queue));
    }
    let dispatch = |cause: String| Ok(Err(Refusal::Dispatch(cause)));
    // `ensureSteeringMessage`, then the target's own command.
    if let Some(cause) = super::commands::steering_refusal(&message.text, &message.attachments) {
        return dispatch(cause.to_owned());
    }
    if let Some(cause) = target_refusal {
        return dispatch(cause.to_owned());
    }
    if status != "running" {
        return dispatch(format!(
            "Target run {run_id} is {status} and cannot be steered."
        ));
    }
    if stopped {
        return dispatch(format!(
            "Target run {run_id} is stopping and cannot be steered."
        ));
    }
    let has_session: bool = transaction
        .prepare_cached(
            "SELECT EXISTS (SELECT 1 FROM orchestration_v2_projection_provider_threads \
             WHERE provider_thread_id = ?1 \
               AND json_extract(payload_json, '$.providerSessionId') IS NOT NULL)",
        )?
        .query_row([text("providerThreadId")], |row| row.get(0))?;
    if !has_session {
        return dispatch(format!(
            "Provider thread {} has no active provider session for steering.",
            text("providerThreadId")
        ));
    }
    if !turn_running {
        return dispatch(format!(
            "No running provider turn found for active run {run_id}."
        ));
    }
    let selection_changed = match selection_change(message.steer.as_ref(), run, model_selection) {
        Ok(changed) => changed,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let force_restart = mode == Mode::Restart
        || super::steer::attachments_need_restart(&session_turns, &message.attachments);
    let policy = match steering_execution(&session_turns, force_restart) {
        Ok(policy) => policy,
        Err(refusal) => return Ok(Err(refusal)),
    };
    // A steer into the running turn runs in the modes the turn started with.
    if policy == super::steer::Policy::Active
        && let Some(limit) = &message.limit
    {
        let (runtime_mode, interaction_mode) =
            turn_started_modes(transaction, text("activeAttemptId"))?;
        if let Some(refusal) = limit.refusal(thread_id, &runtime_mode, &interaction_mode) {
            return Ok(Err(refusal));
        }
    }
    Ok(Ok(Steer::Restart {
        selection_changed,
        policy,
    }))
}

/// Whether an agent sent the message from a thread through the tools (`wakeWorkStartedAt`).
fn agent_sent(message: &Message) -> bool {
    message.created_by == "agent"
        && message.creation_source == "mcp"
        && message.sender_thread_id.is_some()
}

/// Whether the message is a report an agent queued from another thread
/// (`tern_thread_send(mode: "queue")`). Unlike upstream, it does not wait behind a turn that runs
/// and can take it without stopping: that turn may be the one waiting for the report, which
/// then waits for the turn, and only a person's Send now would part them. An agent queueing to
/// its own thread asks for the next turn, and a scheduled prompt is its own turn by design.
fn queued_report(message: &Message, thread_id: &str) -> bool {
    message.explicit_queue
        && agent_sent(message)
        && message.sender_thread_id.as_deref() != Some(thread_id)
        && message.scheduled_task_id.is_none()
        && message.explicit_steer.is_none()
        && !message.fresh_context
}

/// Whether the sender is a child thread this thread delegated a task to.
fn delegated_to_sender(
    transaction: &Transaction<'_>,
    thread_id: &str,
    message: &Message,
) -> rusqlite::Result<bool> {
    let Some(sender) = &message.sender_thread_id else {
        return Ok(false);
    };
    transaction
        .prepare_cached(
            "SELECT EXISTS (SELECT 1 FROM orchestration_v2_projection_subagents \
             WHERE thread_id = ?1 AND origin = 'app_owned' AND child_thread_id = ?2)",
        )?
        .query_row([thread_id, sender.as_str()], |row| row.get(0))
}

/// `orchestrationV2RunWorkStartedAt` of the run that started last, which a run that continues
/// its work counts from.
pub(crate) fn previous_work_started_at(runs: &[Map<String, Value>]) -> Option<Value> {
    let at = |run: &Map<String, Value>| {
        run.get("startedAt")
            .and_then(Value::as_str)
            .and_then(|at| at.parse::<jiff::Timestamp>().ok())
    };
    let ordinal =
        |run: &Map<String, Value>| run.get("ordinal").and_then(Value::as_i64).unwrap_or(0);
    let previous = runs
        .iter()
        .filter(|run| run.get("startedAt").is_some_and(|at| !at.is_null()))
        .max_by(|left, right| {
            at(left)
                .cmp(&at(right))
                .then(ordinal(left).cmp(&ordinal(right)))
        })?;
    Some(
        ["workStartedAt", "startedAt", "requestedAt"]
            .iter()
            .find_map(|key| previous.get(*key).filter(|at| !at.is_null()))
            .cloned()
            .unwrap_or(Value::Null),
    )
}

/// `turnStartedModes`: the modes the run's active attempt started in, full access when it
/// recorded none.
fn turn_started_modes(
    transaction: &Transaction<'_>,
    attempt_id: &str,
) -> rusqlite::Result<(String, String)> {
    let modes: Option<(Option<String>, Option<String>)> = transaction
        .prepare_cached(
            "SELECT json_extract(payload_json, '$.startedModes.runtimeMode'), \
             json_extract(payload_json, '$.startedModes.interactionMode') \
             FROM orchestration_v2_projection_run_attempts WHERE attempt_id = ?1",
        )?
        .query_row([attempt_id], |row| Ok((row.get(0)?, row.get(1)?)))
        .optional()?;
    Ok(match modes {
        Some((Some(runtime), Some(interaction))) => (runtime, interaction),
        _ => ("full-access".to_owned(), "default".to_owned()),
    })
}

/// Whether a queued run carries a message the same agent sent: any queued run when `any`, else
/// only one queued automatically (not held, not explicitly queued).
fn own_message_queued(
    transaction: &Transaction<'_>,
    thread_id: &str,
    sender: Option<&str>,
    any: bool,
) -> rusqlite::Result<bool> {
    let senders = transaction
        .prepare_cached(
            "SELECT json_extract(message.payload_json, '$.senderThreadId') \
             FROM orchestration_v2_projection_runs AS run \
             JOIN orchestration_v2_projection_messages AS message \
               ON message.message_id = json_extract(run.payload_json, '$.userMessageId') \
             WHERE run.thread_id = ?1 AND run.status = 'queued' \
               AND (?2 OR (json_extract(run.payload_json, '$.queueHeld') IS NOT 1 \
                 AND json_extract(run.payload_json, '$.explicitQueue') IS NOT 1)) \
               AND json_extract(message.payload_json, '$.createdBy') = 'agent'",
        )?
        .query_map(rusqlite::params![thread_id, any], |row| {
            row.get::<_, Option<String>>(0)
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(senders.iter().any(|queued| queued.as_deref() == sender))
}

/// `PROVIDER_SEND_TURN_MAX_INPUT_CHARS`, which turn start checks the prompt against.
const MAX_INPUT_CHARS: usize = 120_000;

fn trimmed(object: &Map<String, Value>, key: &str) -> Option<String> {
    let text = js_trim(object.get(key)?.as_str()?);
    (!text.is_empty()).then(|| text.to_owned())
}

fn literal(object: &Map<String, Value>, key: &str, allowed: &[&str]) -> Result<String, Undecoded> {
    match object.get(key).and_then(Value::as_str) {
        Some(value) if allowed.contains(&value) => Ok(value.to_owned()),
        _ => Err(None),
    }
}

/// `ModelSelection`: an instance, a model, and the options it was chosen with, which decode to
/// their array form (`ProviderOptionSelections`).
pub fn model_selection(value: Option<&Value>) -> Result<Value, Undecoded> {
    let Some(Value::Object(selection)) = value else {
        return Err(None);
    };
    if let Some(key) = selection
        .keys()
        .find(|key| !matches!(key.as_str(), "instanceId" | "model" | "options"))
    {
        return Err(Some(format!("`{key}` of a model selection")));
    }
    let (Some(instance), Some(model)) = (
        trimmed(selection, "instanceId"),
        trimmed(selection, "model"),
    ) else {
        return Err(None);
    };
    let mut decoded = json!({ "instanceId": instance, "model": model });
    match selection.get("options") {
        None | Some(Value::Null) => {}
        Some(options) => decoded["options"] = Value::Array(option_selections(options)?),
    }
    Ok(decoded)
}

/// `ProviderOptionSelections`: an array of `{ id, value }`, or the older object of values by id,
/// which keeps its usable entries (`coerceLegacyOptionsObjectToArray`).
fn option_selections(options: &Value) -> Result<Vec<Value>, Undecoded> {
    match options {
        Value::Array(selections) => selections
            .iter()
            .map(|selection| {
                let selection = selection.as_object().ok_or(None)?;
                let id = trimmed(selection, "id").ok_or(None)?;
                let value = match selection.get("value") {
                    Some(Value::Bool(value)) => json!(value),
                    Some(Value::String(_)) => json!(trimmed(selection, "value").ok_or(None)?),
                    _ => return Err(None),
                };
                Ok(json!({ "id": id, "value": value }))
            })
            .collect(),
        Value::Object(legacy) => Ok(legacy
            .iter()
            .filter_map(|(id, value)| {
                let id = js_trim(id);
                let value = match value {
                    Value::String(text) => {
                        Some(js_trim(text)).filter(|text| !text.is_empty())?.into()
                    }
                    Value::Bool(value) => json!(value),
                    _ => return None,
                };
                (!id.is_empty()).then(|| json!({ "id": id, "value": value }))
            })
            .collect()),
        _ => Err(None),
    }
}

/// The fields of `thread.create` own mode applies; any other is refused.
const CREATE_FIELDS: &[&str] = &[
    "type",
    "commandId",
    "threadId",
    "projectId",
    "title",
    "titleRenamed",
    "modelSelection",
    "runtimeMode",
    "interactionMode",
    "branch",
    "worktreePath",
    "createdBy",
    "creationSource",
];

pub fn decode_create(object: &Map<String, Value>) -> Result<Create, Undecoded> {
    if let Some(key) = object
        .keys()
        .find(|key| !CREATE_FIELDS.contains(&key.as_str()))
    {
        return Err(Some(format!("`{key}` of `thread.create`")));
    }
    let nullable_trimmed = |key: &str| match object.get(key) {
        Some(Value::Null) => Ok(Value::Null),
        Some(Value::String(_)) => trimmed(object, key).map(Value::String).ok_or(None),
        _ => Err(None),
    };
    let branch = nullable_trimmed("branch")?;
    let worktree_path = nullable_trimmed("worktreePath")?;
    Ok(Create {
        project_id: trimmed(object, "projectId").ok_or(None)?,
        title: trimmed(object, "title").ok_or(None)?,
        title_renamed: match object.get("titleRenamed") {
            None => None,
            Some(Value::Bool(renamed)) => Some(*renamed),
            Some(_) => return Err(None),
        },
        model_selection: model_selection(object.get("modelSelection"))?,
        runtime_mode: literal(object, "runtimeMode", RUNTIME_MODES)?,
        interaction_mode: literal(object, "interactionMode", INTERACTION_MODES)?,
        branch,
        worktree_path,
        created_by: literal(object, "createdBy", ACTORS)?,
        creation_source: literal(object, "creationSource", SOURCES)?,
        tool_overrides: None,
        link_origin: None,
    })
}

/// The fields of `message.dispatch` own mode applies; any other is refused.
const MESSAGE_FIELDS: &[&str] = &[
    "type",
    "freshContext",
    "scheduledTaskId",
    "explicitQueue",
    "commandId",
    "threadId",
    "messageId",
    "text",
    "context",
    "attachments",
    "createdBy",
    "creationSource",
    "dispatchMode",
    "deliveryIntent",
    "senderThreadId",
    "manualContinuationOfRunId",
    "usageLimitContinuationOfRunId",
    "usageLimitRecoveryRequestId",
];

pub fn decode_message(object: &Map<String, Value>) -> Result<Message, Undecoded> {
    if let Some(key) = object
        .keys()
        .find(|key| !MESSAGE_FIELDS.contains(&key.as_str()))
    {
        return Err(Some(format!("`{key}` of `message.dispatch`")));
    }
    let Some(Value::Array(sent)) = object.get("attachments") else {
        return Err(None);
    };
    let mut attachments = Vec::with_capacity(sent.len());
    for attachment in sent {
        match crate::legacy::attachment(attachment) {
            crate::legacy::Decoded::Value(value) => attachments.push(value),
            crate::legacy::Decoded::Refused => return Err(None),
            crate::legacy::Decoded::Unported => {
                return Err(Some(
                    "an attachment with a capture source (PR 13)".to_owned(),
                ));
            }
        }
    }
    let dispatch_mode = object.get("dispatchMode").and_then(Value::as_object);
    let mut explicit_steer = None;
    let mut prepare = None;
    let queue = match dispatch_mode
        .and_then(|mode| mode.get("type"))
        .and_then(Value::as_str)
    {
        Some("start_immediately") => false,
        Some("queue_after_active") => true,
        Some(kind @ ("steer_active" | "restart_active")) => {
            let target = dispatch_mode
                .and_then(|mode| trimmed(mode, "targetRunId"))
                .ok_or(None)?;
            explicit_steer = Some((kind == "restart_active", target));
            false
        }
        // `defer_start`: the run waits in `preparing` until its workspace is ready, as a launch
        // that reuses a thread sends its first message.
        Some("defer_start") => {
            match dispatch_mode.and_then(|mode| mode.get("workspaceStrategy")) {
                None => {
                    return Err(Some(
                        "a deferred start without a workspace strategy".to_owned(),
                    ));
                }
                Some(Value::Object(strategy)) => {
                    prepare = Some(crate::threads::launch::decode_strategy(strategy)?.encode());
                }
                Some(_) => return Err(None),
            }
            false
        }
        _ => return Err(None),
    };
    let sender_thread_id = match object.get("senderThreadId") {
        None => None,
        Some(_) => Some(trimmed(object, "senderThreadId").ok_or(None)?),
    };
    let delivery_intent = match object.get("deliveryIntent") {
        None => None,
        Some(Value::String(intent)) if matches!(intent.as_str(), "auto" | "steer" | "restart") => {
            Some(intent.clone())
        }
        Some(_) => return Err(None),
    };
    let created_by = literal(object, "createdBy", ACTORS)?;
    // A scheduled task's prompt is sent as whoever made the task, and an agent's message comes
    // through its tools; the server's own messages are decided where they are made.
    if created_by == "system" && object.get("scheduledTaskId").is_none() {
        return Err(Some(format!("a message from an {created_by}")));
    }
    let Some(Value::String(text)) = object.get("text") else {
        return Err(None);
    };
    let fresh_context = match object.get("freshContext") {
        None => false,
        Some(Value::Bool(fresh)) => *fresh,
        Some(_) => return Err(None),
    };
    let explicit_queue = match object.get("explicitQueue") {
        None => false,
        Some(Value::Bool(true)) => true,
        Some(_) => return Err(None),
    };
    let scheduled_task_id = match object.get("scheduledTaskId") {
        None => None,
        Some(Value::String(task)) if !task.trim().is_empty() => Some(task.clone()),
        Some(_) => return Err(None),
    };
    let context = match object.get("context") {
        None => None,
        Some(context) => Some(crate::composer_context::decode(context)?),
    };
    let manual_continuation_of = match object.get("manualContinuationOfRunId") {
        None => None,
        Some(_) => Some(trimmed(object, "manualContinuationOfRunId").ok_or(None)?),
    };
    let usage_limit_continuation_of = match object.get("usageLimitContinuationOfRunId") {
        None => None,
        Some(_) => Some(trimmed(object, "usageLimitContinuationOfRunId").ok_or(None)?),
    };
    let usage_limit_recovery_request_id = match object.get("usageLimitRecoveryRequestId") {
        None => None,
        Some(_) => Some(trimmed(object, "usageLimitRecoveryRequestId").ok_or(None)?),
    };
    Ok(Message {
        message_id: trimmed(object, "messageId").ok_or(None)?,
        text: text.clone(),
        attachments,
        created_by,
        creation_source: literal(object, "creationSource", SOURCES)?,
        prepare,
        title_seed: None,
        queue,
        delivery_intent,
        notification: None,
        delegated_completion: None,
        restart_continuation_of: None,
        manual_continuation_of,
        usage_limit_continuation_of,
        usage_limit_recovery_request_id,
        switch: None,
        fork: None,
        import: None,
        fresh_context,
        scheduled_task_id,
        explicit_queue,
        steer: None,
        sender_thread_id,
        explicit_steer,
        context,
        limit: None,
    })
}

/// `notificationTurnItem`: an automatic message's item shows its notice instead of its text.
pub(crate) fn notification_item(item: &mut Map<String, Value>, notification: &Map<String, Value>) {
    for key in [
        "createdBy",
        "creationSource",
        "type",
        "messageId",
        "inputIntent",
        "text",
        "context",
        "attachments",
        "modelSwitch",
    ] {
        item.shift_remove(key);
    }
    item.insert("type".into(), json!("notification"));
    item.extend(
        notification
            .iter()
            .map(|(key, value)| (key.clone(), value.clone())),
    );
}

/// What intake needs to know of the providers: each instance's driver, from the settings, and
/// whether a bridge can run turns.
pub trait Providers {
    /// The driver of an instance the bridge hosts, or why own mode does not run it.
    fn driver(&self, instance_id: &str) -> Result<String, String>;
}

/// `OrchestratorSubagentThreadReadOnlyError`'s message.
pub(crate) const SUBAGENT_READ_ONLY: &str = "This subagent is run by its provider and cannot take messages. Message the parent thread instead.";

/// `isProviderNativeSubagentThread`.
pub(crate) fn is_native_subagent(thread: &Thread) -> bool {
    thread
        .get("lineage")
        .is_some_and(|lineage| lineage["relationshipToParent"] == "subagent")
        && thread.text("creationSource") == Some("provider")
}

fn not_applied(what: impl Into<String>) -> Refusal {
    Refusal::NotApplied(what.into())
}

/// `dispatchThreadCreate`.
pub fn create(
    transaction: &Transaction<'_>,
    thread_id: &str,
    create: &Create,
    now: i64,
) -> rusqlite::Result<Result<Plan, Refusal>> {
    // Tombstones reserve their ids too.
    let exists = transaction
        .prepare_cached("SELECT 1 FROM orchestration_v2_projection_threads WHERE thread_id = ?1")?
        .query_row([thread_id], |_| Ok(()))
        .optional()?
        .is_some();
    if exists {
        return Ok(Err(Refusal::Failed {
            name: "OrchestratorThreadAlreadyExistsError",
            message: format!("Thread {thread_id} already exists. Use a new thread id."),
        }));
    }
    let now = iso(now);
    let instance = create.model_selection["instanceId"].clone();
    let mut fields = vec![
        ("createdBy", json!(create.created_by)),
        ("creationSource", json!(create.creation_source)),
        ("id", json!(thread_id)),
        ("projectId", json!(create.project_id)),
        ("title", json!(create.title)),
    ];
    if create.title_renamed == Some(true) {
        fields.push(("titleRenamed", json!(true)));
    }
    fields.extend([
        ("providerInstanceId", instance.clone()),
        ("modelSelection", create.model_selection.clone()),
        ("runtimeMode", json!(create.runtime_mode)),
        ("interactionMode", json!(create.interaction_mode)),
        ("branch", create.branch.clone()),
        ("worktreePath", create.worktree_path.clone()),
    ]);
    if let Some(overrides) = &create.tool_overrides {
        fields.push(("toolOverrides", overrides.clone()));
    }
    if let Some(origin) = &create.link_origin {
        fields.push(("linkOrigin", origin.clone()));
    }
    fields.extend([
        ("activeProviderThreadId", Value::Null),
        ("pullRequests", json!([])),
        (
            "lineage",
            json!({ "parentThreadId": null, "relationshipToParent": null, "rootThreadId": thread_id }),
        ),
        ("forkedFrom", Value::Null),
        ("createdAt", json!(now)),
        ("updatedAt", json!(now)),
        ("archivedAt", Value::Null),
        ("settledOverride", Value::Null),
        ("settledAt", Value::Null),
        ("snoozedUntil", Value::Null),
        ("snoozedAt", Value::Null),
        ("lastVisitedAt", Value::Null),
        ("deletedAt", Value::Null),
    ]);
    let Ok(payload) = Thread(ordered(&fields)).encode() else {
        return Ok(Err(not_applied("a thread Rust cannot write exactly")));
    };
    Ok(Ok(Plan {
        events: vec![Event {
            kind: "thread.created",
            thread_id: thread_id.to_owned(),
            provider_instance_id: instance.as_str().map(str::to_owned),
            occurred_at: now,
            thread: Some(payload.clone()),
            payload,
            ..Event::default()
        }],
        ..Plan::default()
    }))
}

/// Decide an initial message against the new thread before committing either one.
pub(crate) fn create_with_message(
    transaction: &Transaction<'_>,
    thread_id: &str,
    command_id: &str,
    create: &Create,
    initial: Option<&Message>,
    providers: &dyn Providers,
    now: i64,
) -> rusqlite::Result<Result<Plan, Refusal>> {
    let mut plan = match self::create(transaction, thread_id, create, now)? {
        Ok(plan) => plan,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let Some(initial) = initial else {
        return Ok(Ok(plan));
    };
    let Some(thread) = plan.events[0].thread.as_ref() else {
        return Ok(Err(not_applied("a thread Rust cannot write exactly")));
    };
    transaction.execute_batch("SAVEPOINT create_with_message")?;
    let decided = thread::write(transaction, thread)
        .and_then(|()| message(transaction, thread_id, command_id, initial, providers, now));
    transaction.execute_batch("ROLLBACK TO create_with_message; RELEASE create_with_message")?;
    match decided? {
        Ok(message) => {
            plan.events.extend(message.events);
            plan.effects.extend(message.effects);
            Ok(Ok(plan))
        }
        Err(refusal) => Ok(Err(refusal)),
    }
}

/// `modelSwitchSince`: the change of model a new run brings, measured from the latest run the
/// timeline shows through its message or its handoff row; `Null` (left out) when there is none.
pub(crate) fn model_switch_since(
    transaction: &Transaction<'_>,
    thread_id: &str,
    to: &Value,
) -> rusqlite::Result<Value> {
    // `isShownUserMessageItem`: clients hide pending queued messages, fold async answers into
    // their question and show `/compact` as a compaction row.
    let shown: std::collections::HashSet<String> = transaction
        .prepare_cached(
            "SELECT json_extract(payload_json, '$.messageId'), \
             json_extract(payload_json, '$.inputIntent'), status, \
             json_extract(payload_json, '$.text'), \
             COALESCE(json_array_length(payload_json, '$.attachments'), 0) \
             FROM orchestration_v2_projection_turn_items \
             WHERE thread_id = ?1 AND type = 'user_message'",
        )?
        .query_map([thread_id], |row| {
            Ok((
                row.get::<_, Option<String>>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, Option<String>>(3)?,
                row.get::<_, i64>(4)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .filter_map(|(id, intent, status, text, attachments)| {
            let id = id?;
            let queued = intent.as_deref() == Some("queued_turn") && status == "pending";
            let compaction = attachments == 0
                && js_trim(text.as_deref().unwrap_or_default()).to_lowercase() == "/compact";
            (!queued && !id.starts_with("async-answer:") && !compaction).then_some(id)
        })
        .collect();
    let runs = transaction
        .prepare_cached(
            "SELECT ordinal, status, json_extract(payload_json, '$.modelSelection'), \
             json_extract(payload_json, '$.userMessageId'), \
             json_type(payload_json, '$.contextHandoffId') IN ('text'), \
             json_extract(payload_json, '$.completedAt') \
             FROM orchestration_v2_projection_runs WHERE thread_id = ?1",
        )?
        .query_map([thread_id], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, Option<String>>(3)?,
                row.get::<_, bool>(4)?,
                row.get::<_, Option<String>>(5)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    // `runRanAfter`: the later end, a run still going last, then the higher ordinal.
    let previous = runs
        .into_iter()
        .filter(|(_, status, _, message, handoff, _)| {
            status != "rolled_back"
                && status != "queued"
                && (*handoff || message.as_ref().is_some_and(|id| shown.contains(id)))
        })
        .max_by_key(|(ordinal, _, _, _, _, completed)| {
            let end = completed
                .as_deref()
                .and_then(thread::parse_millis)
                .unwrap_or(i64::MAX);
            (end, *ordinal)
        });
    let from = previous
        .and_then(|(_, _, selection, ..)| selection)
        .and_then(|selection| serde_json::from_str::<Value>(&selection).ok());
    Ok(match from {
        Some(from) if !super::selection::selections_equal(&from, to) => {
            json!({ "from": from, "to": to })
        }
        _ => Value::Null,
    })
}

/// Where the thread's turns run: its worktree, or else its project's folder
/// (`RuntimePolicy.resolve`); `None` when its project is gone.
pub(crate) fn workspace(
    transaction: &Transaction<'_>,
    thread: &Thread,
) -> rusqlite::Result<Option<String>> {
    let root = transaction
        .prepare_cached(
            "SELECT workspace_root FROM projection_projects \
             WHERE project_id = ?1 AND deleted_at IS NULL",
        )?
        .query_row([thread.text("projectId").unwrap_or_default()], |row| {
            row.get::<_, String>(0)
        })
        .optional()?;
    Ok(root.map(|root| thread.text("worktreePath").map_or(root, str::to_owned)))
}

/// Whether `cwd` is in a Git repository, where a turn's checkpoints write refs.
pub fn in_repository(cwd: &str) -> bool {
    std::process::Command::new("git")
        .args(["-C", cwd, "rev-parse", "--git-dir"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map_or(true, |status| status.success())
}

/// Checks `usageLimitContinuationOfRunId` and `usageLimitRecoveryRequestId`.
///
/// Returns `Ok(Some(outcome))` when the request is stale or blocked (in which case upstream
/// emits a no-op or requestId-bumping `thread.metadata-updated` and exits without starting a run),
/// or `Ok(None)` when the continuation is current and may start.
fn usage_limit_continuation(
    transaction: &Transaction<'_>,
    thread_id: &str,
    command_id: &str,
    thread: &mut Thread,
    source: &str,
    request_id: Option<&str>,
    now: i64,
) -> rusqlite::Result<Option<Result<Plan, Refusal>>> {
    let runs = control::runs(transaction, thread_id)?;
    let run = control::latest_executed(&runs)
        .filter(|run| run.get("status").and_then(Value::as_str) == Some("failed"));
    let failure = match run {
        Some(run) => control::root_failure(transaction, run)?,
        None => None,
    };
    let snapshot = tern_server_store::Snapshot::owned(transaction);
    let shells = tern_server_projection::shell::threads(
        &snapshot,
        &tern_server_projection::shell::rows::Filter {
            thread_id: Some(thread_id),
            location: tern_server_projection::shell::rows::Location::Any,
            thread_ids: None,
            include_deleted: true,
        },
    )?;
    let Ok(shells) = shells else {
        return Ok(Some(Err(not_applied(
            "a thread whose shell Rust does not read yet",
        ))));
    };
    let shell_last_error_class = shells
        .threads
        .iter()
        .chain(&shells.archived_threads)
        .find(|shell| shell["id"].as_str() == Some(thread_id))
        .and_then(|shell| shell["lastErrorClass"].as_str());
    let has_pending_request: bool = transaction
        .prepare_cached(
            "SELECT EXISTS (SELECT 1 FROM orchestration_v2_projection_runtime_requests \
             WHERE thread_id = ?1 AND status = 'pending')",
        )?
        .query_row([thread_id], |row| row.get(0))?;
    let recovery = thread
        .get("limitRecovery")
        .filter(|value| !value.is_null())
        .cloned();
    let recovery_auto_resume = recovery
        .as_ref()
        .and_then(|r| r.get("autoResume"))
        .and_then(Value::as_bool)
        == Some(true);
    let recovery_request_id = recovery
        .as_ref()
        .and_then(|r| r.get("requestId"))
        .and_then(Value::as_str);
    let recovery_run_id = recovery
        .as_ref()
        .and_then(|r| r.get("runId"))
        .and_then(Value::as_str);
    let recovery_reset_at = recovery
        .as_ref()
        .and_then(|r| r.get("resetAt"))
        .and_then(Value::as_str);
    let recovery_reset_ms = recovery_reset_at.and_then(thread::parse_millis);
    let failure_class = failure
        .as_ref()
        .and_then(|f| f.get("class"))
        .and_then(Value::as_str);
    let failure_reset_at = failure
        .as_ref()
        .and_then(|f| f.get("resetAt"))
        .and_then(Value::as_str);
    let snoozed = thread
        .millis("snoozedUntil")
        .is_some_and(|until| until > now);
    let stale = run.and_then(|r| r.get("id")).and_then(Value::as_str) != Some(source)
        || failure_class != Some("usage_limit")
        || shell_last_error_class != Some("usage_limit")
        || !recovery_auto_resume
        || recovery_request_id != request_id
        || recovery_run_id != Some(source)
        || recovery_reset_at != failure_reset_at
        || recovery_reset_ms.is_none_or(|ms| ms > now)
        || thread.archived()
        || thread.deleted()
        || thread.settled_override() == Some("settled")
        || thread.provider_instance_id()
            != run
                .and_then(|r| r.get("providerInstanceId"))
                .and_then(Value::as_str)
        || has_pending_request
        || snoozed;
    if !stale {
        return Ok(None);
    }
    if recovery_auto_resume
        && recovery_request_id == request_id
        && recovery_run_id == Some(source)
        && snoozed
        && let Some(rec) = &recovery
    {
        let bumped = match crate::threads::decide::limit_recovery_with(
            rec,
            &[("requestId", json!(command_id))],
        ) {
            Ok(bumped) => bumped,
            Err(refusal) => return Ok(Some(Err(refusal))),
        };
        thread.set("limitRecovery", bumped);
    }
    let Ok(payload) = thread.encode() else {
        return Ok(Some(Err(not_applied(
            "a thread whose stored payload Rust cannot write back exactly",
        ))));
    };
    Ok(Some(Ok(Plan {
        events: vec![Event {
            kind: "thread.metadata-updated",
            thread_id: thread_id.to_owned(),
            provider_instance_id: None,
            occurred_at: iso(now),
            thread: Some(payload.clone()),
            payload,
            ..Event::default()
        }],
        ..Plan::default()
    })))
}

/// `dispatchMessage` for a user's message to an idle thread.
pub fn message(
    transaction: &Transaction<'_>,
    thread_id: &str,
    command_id: &str,
    message: &Message,
    providers: &dyn Providers,
    now: i64,
) -> rusqlite::Result<Result<Plan, Refusal>> {
    let mut thread = match thread::read(transaction, thread_id)? {
        None => return Ok(Err(Refusal::Missing)),
        Some(Err(_)) => {
            return Ok(Err(not_applied(
                "a thread whose stored payload Rust cannot write back exactly",
            )));
        }
        Some(Ok(thread)) => thread,
    };
    // `refuseNativeSubagentMessage`: a provider runs its own subagents.
    if is_native_subagent(&thread) {
        return Ok(Err(Refusal::Failed {
            name: "OrchestratorSubagentThreadReadOnlyError",
            message: SUBAGENT_READ_ONLY.to_owned(),
        }));
    }
    // A Resume starts at once from the run that ran last, while it can still go on.
    if let Some(source) = &message.manual_continuation_of
        && (message.queue
            || message.explicit_steer.is_some()
            || message.prepare.is_some()
            || !super::manual::resumable(transaction, thread_id, &thread, source)?)
    {
        return Ok(Err(Refusal::Dispatch(super::manual::REFUSED.to_owned())));
    }
    if let Some(source) = &message.usage_limit_continuation_of
        && let Some(plan) = usage_limit_continuation(
            transaction,
            thread_id,
            command_id,
            &mut thread,
            source,
            message.usage_limit_recovery_request_id.as_deref(),
            now,
        )?
    {
        return Ok(plan);
    }
    if thread.deleted() || thread.archived() {
        return Ok(Err(not_applied(
            "a message to a deleted or archived thread",
        )));
    }
    // A fork of a run takes messages, and so does a side chat; child threads do not yet.
    let lineage = thread.get("lineage").cloned().unwrap_or(Value::Null);
    let side_chat = lineage["relationshipToParent"] == "fork" && lineage["sideChat"] == true;
    let run_fork = lineage["relationshipToParent"] == "fork"
        && (side_chat
            || thread
                .get("forkedFrom")
                .is_some_and(|forked| forked["type"] == "run"));
    if thread
        .text("historyOrigin")
        .is_some_and(|origin| origin != "v1_import")
    {
        return Ok(Err(not_applied(
            "a message to a thread imported from a provider's session (not ported)",
        )));
    }
    // A task an agent delegated (`delegate_task`) runs in a child thread of its own, which takes
    // the task as its first message. Later messages there continue the task as a follow-up,
    // which the delegation tools record; own mode does not record follow-ups yet.
    let delegated_child = lineage["relationshipToParent"] == "subagent"
        && super::ids::is_delegated_task_thread(thread_id);
    // A server's wake that reports the child's own delegated tasks is not a follow-up: a
    // delegated agent may delegate in turn, and its results must reach it.
    if delegated_child
        && message.delegated_completion.is_none()
        && transaction
            .prepare_cached("SELECT 1 FROM orchestration_v2_projection_runs WHERE thread_id = ?1")?
            .exists([thread_id])?
    {
        return Ok(Err(not_applied(
            "a follow-up message to a delegated task's thread (follow-ups of the delegation \
             tools are not ported)",
        )));
    }
    if !run_fork
        && !delegated_child
        && (!lineage["relationshipToParent"].is_null() || thread.has("forkedFrom"))
    {
        return Ok(Err(not_applied("a message to a child thread (PR 13)")));
    }
    // A delegated completion's wake reports the results of the tasks its delivery names, while
    // that delivery is still the cohort's.
    let delegated_completion = match &message.delegated_completion {
        None => None,
        Some(requested) => {
            match delegated_completion(transaction, thread_id, message, requested)? {
                Ok(completion) => Some(completion),
                Err(refusal) => return Ok(Err(refusal)),
            }
        }
    };
    let wake_detail = delegated_completion
        .as_ref()
        .map(|(_, detail)| detail.clone());
    let text = wake_detail.as_deref().unwrap_or(message.text.as_str());
    let maintenance = super::commands::is_maintenance(text, &message.attachments);
    // A Resume's message carries no text and shows a notice; the provider resumes its own turn.
    let (stored_text, stored_notification) = match &message.manual_continuation_of {
        Some(_) => ("", Some(super::manual::notification())),
        None => (text, message.notification.clone()),
    };
    let length = text.encode_utf16().count();
    if length > MAX_INPUT_CHARS {
        return Ok(Err(Refusal::Dispatch(format!(
            "The message is {length} characters long, and a message holds at most {MAX_INPUT_CHARS}. Shorten it, then send it again."
        ))));
    }

    let runs = control::runs(transaction, thread_id)?;
    let run_text = |run: &Map<String, Value>, key: &str| {
        run.get(key).and_then(Value::as_str).map(str::to_owned)
    };
    let ordinal_of =
        |run: &Map<String, Value>| run.get("ordinal").and_then(Value::as_i64).unwrap_or(0);
    let fresh = message.fresh_context;
    // `resolveMessageDispatch`: a message to a thread with a run under way queues behind it,
    // unless its delivery intent steers the run's turn.
    let active_run = runs.iter().find(|run| control::is_active(run));
    let mut steer_target = None;
    // `steerWhenReadyRunId`: a steer for a turn that has not started waits for it in the queue.
    let mut park_on = None;
    let mut selection_changed = false;
    // A delivery intent decides how the message joins the active run; without one, an agent's
    // explicit `steer_active` or `restart_active` names the run it steers. A fresh send never
    // joins a running turn.
    let explicit = match (&message.delivery_intent, &message.explicit_steer) {
        (None, Some((restart, target))) => {
            let Some(run) = runs
                .iter()
                .find(|run| run_text(run, "id").as_deref() == Some(target))
            else {
                return Ok(Err(Refusal::Dispatch(format!(
                    "Target run {target} was not found."
                ))));
            };
            // The client may still show a running turn while its completion is being projected:
            // steering is too late, so the message is a new turn.
            let status = run_text(run, "status").unwrap_or_default();
            let late = status == "completed" || (*restart && !control::is_active(run));
            (!late).then_some((if *restart { "restart" } else { "steer" }, run))
        }
        _ => None,
    };
    let steering = match (&message.delivery_intent, active_run) {
        (Some(intent), Some(run)) => Some((intent.as_str(), run)),
        (None, Some(run)) if queued_report(message, thread_id) => Some(("queue", run)),
        _ => explicit,
    };
    if let (Some((intent, run)), false) = (steering, fresh) {
        let selection = thread.get("modelSelection").cloned().unwrap_or(Value::Null);
        match steer_mode(transaction, thread_id, message, intent, run, &selection)? {
            Ok(Steer::Queue) => {}
            // A queued report only joins a turn as it runs: it never parks for a turn that has
            // not started, nor restarts one.
            Ok(Steer::Park) if intent == "queue" => {}
            Ok(Steer::Restart { policy, .. })
                if intent == "queue" && policy != super::steer::Policy::Active => {}
            Ok(Steer::Park) => park_on = run_text(run, "id"),
            Ok(Steer::Restart {
                selection_changed: changed,
                policy,
            }) => {
                steer_target = Some((run, policy));
                selection_changed = changed;
            }
            // A report the running turn cannot take now waits for its own turn, as it asked.
            Err(_) if intent == "queue" => {}
            Err(refusal) => return Ok(Err(refusal)),
        }
    }
    let queue_behind = if steer_target.is_some() {
        None
    } else {
        active_run
    };
    // Own mode hands context over only between a thread's own provider threads. A merge from a
    // fork that was applied or superseded no longer counts, as upstream reads only pending ones.
    let pending_merge = transaction
        .prepare_cached(
            "SELECT EXISTS (SELECT 1 FROM orchestration_v2_projection_context_transfers \
               WHERE target_thread_id = ?1 AND type = 'merge_back' AND status = 'pending')",
        )?
        .query_row([thread_id], |row| row.get::<_, bool>(0))?;
    if pending_merge {
        return Ok(Err(not_applied(
            "a message that applies a merge from a fork (merging is a delegation tool, which is \
             not ported)",
        )));
    }
    let delegated = transaction
        .prepare_cached(
            "SELECT EXISTS (SELECT 1 FROM orchestration_v2_projection_context_transfers \
               WHERE (target_thread_id = ?1 OR source_thread_id = ?1) \
                 AND type NOT IN ('fork', 'merge_back') \
                 AND (type <> 'provider_handoff' OR target_thread_id <> source_thread_id) \
                 AND (type NOT IN ('subagent_spawn', 'subagent_result') OR status <> 'consumed'))",
        )?
        .query_row([thread_id], |row| row.get::<_, bool>(0))?;
    if delegated {
        return Ok(Err(not_applied(
            "a thread that handed context to another thread (handoffs other than forks and \
             delegated tasks are not ported)",
        )));
    }
    // `pendingForkTransferForThread`: a fork's first message carries its source's history.
    let mut pending_fork = super::fork::pending_transfer(transaction, thread_id)?;
    // A fresh session drops a fork's pending context; a scheduled fresh run is a side
    // conversation and must not.
    let superseded_fork = if fresh && message.scheduled_task_id.is_none() {
        pending_fork.take()
    } else {
        None
    };
    let mut queued_messages = Vec::new();
    for run in runs
        .iter()
        .filter(|run| run_text(run, "status").as_deref() == Some("queued"))
    {
        let stored = match run_text(run, "userMessageId") {
            Some(id) => control::message(transaction, thread_id, &id)?,
            None => None,
        };
        // The queue never starts a run without its message, so nothing may wait behind one.
        let Some(stored) = stored else {
            return Ok(Err(not_applied(
                "a message to a thread whose queue holds a run without its message",
            )));
        };
        queued_messages.push((run, stored));
    }
    let model_selection = thread.get("modelSelection").cloned().unwrap_or(Value::Null);
    let Some(instance) = model_selection["instanceId"].as_str().map(str::to_owned) else {
        return Ok(Err(not_applied("a thread without a model selection")));
    };
    // `queueTailModelSelection`: a queued message runs on the model the queue ends with, which
    // one that follows the thread, such as an automatic message, does not change.
    if queue_behind.is_some()
        && park_on.is_none()
        && queued_messages.iter().any(|(run, stored)| {
            !control::follows_thread_selection(stored)
                && !super::selection::selections_equal(
                    run.get("modelSelection").unwrap_or(&Value::Null),
                    &model_selection,
                )
        })
    {
        return Ok(Err(not_applied(
            "a message queued behind a run on another model",
        )));
    }
    let model_switch = model_switch_since(transaction, thread_id, &model_selection)?;
    let driver = match providers.driver(&instance) {
        Ok(driver) => driver,
        Err(what) => return Ok(Err(not_applied(what))),
    };
    // `goalDriverFor`: these drivers track a goal the command sets or ends.
    if super::commands::is_goal(text, &message.attachments)
        && matches!(driver.as_str(), "codex" | "claudeAgent" | "antigravity")
    {
        return Ok(Err(not_applied(
            "a /goal command to a provider that tracks goals",
        )));
    }
    let Some(cwd) = workspace(transaction, &thread)? else {
        return Ok(Err(not_applied("a thread whose project is gone")));
    };

    // The conversation's provider thread is reused, with the defaults decoding adds
    // (`dispatchProviderThread`); after a provider switch the run goes to a provider thread of
    // the selected instance (`switch`). A fresh run starts a new one, and releases the session of
    // the active one.
    let mut instance_changed = false;
    let dispatched = if fresh {
        match thread.text("activeProviderThreadId") {
            None => None,
            Some(id) => control::provider_thread(transaction, id)?,
        }
    } else {
        super::boundary::conversation_provider_thread(
            transaction,
            thread_id,
            thread.text("activeProviderThreadId"),
        )?
    };
    let active = match &dispatched {
        None => None,
        Some(stored) => match schemas::provider_thread(stored) {
            Some(decoded) if decoded["providerInstanceId"].as_str() == Some(&instance) => {
                (!fresh).then_some(decoded)
            }
            Some(_) => {
                instance_changed = true;
                None
            }
            None => {
                return Ok(Err(not_applied(
                    "a provider thread Rust cannot write back exactly",
                )));
            }
        },
    };

    let switching = instance_changed && !fresh;
    // `legacyImportRecoveryHandoff`: the switch path hands an imported transcript over too.
    if switching && super::imported::before_first_completed_run(transaction, thread_id)? {
        return Ok(Err(not_applied(
            "a provider switch on an imported thread before its first completed turn",
        )));
    }
    let mut events = Vec::new();
    let instance_value = Some(instance.clone());
    if !thread.has("lastVisitedAt") && !maintenance {
        // Offset so a completion in the same millisecond is still unread.
        let visited = iso(now - 1);
        thread.set("lastVisitedAt", json!(visited));
        let Ok(payload) = thread.encode() else {
            return Ok(Err(not_applied("a thread Rust cannot write exactly")));
        };
        events.push(Event {
            kind: "thread.metadata-updated",
            thread_id: thread_id.to_owned(),
            provider_instance_id: thread.provider_instance_id().map(str::to_owned),
            occurred_at: iso(now),
            thread: Some(payload.clone()),
            payload,
            ..Event::default()
        });
    }
    // A message wakes a settled thread, and one someone sent ends its snooze; background wakes
    // and scheduled runs continue work the user snoozed.
    let automatic_wake = message.notification.is_some()
        || message.delegated_completion.is_some()
        || message.scheduled_task_id.is_some();
    for (kind, wakes) in [
        ("thread.unsettled", thread.has("settledOverride")),
        (
            "thread.unsnoozed",
            thread.has("snoozedUntil") && !automatic_wake,
        ),
    ] {
        if !wakes {
            continue;
        }
        if kind == "thread.unsettled" {
            let unsettled_at = if thread.settled_override() == Some("active") {
                thread.get("unsettledAt").cloned().unwrap_or(Value::Null)
            } else {
                json!(iso(now))
            };
            thread.set("settledOverride", Value::Null);
            thread.set("settledAt", Value::Null);
            thread.set("unsettledAt", unsettled_at);
        } else {
            thread.set("snoozedUntil", Value::Null);
            thread.set("snoozedAt", Value::Null);
        }
        thread.set("updatedAt", json!(iso(now)));
        let Ok(payload) = thread.encode() else {
            return Ok(Err(not_applied("a thread Rust cannot write exactly")));
        };
        events.push(Event {
            kind,
            thread_id: thread_id.to_owned(),
            provider_instance_id: thread.provider_instance_id().map(str::to_owned),
            occurred_at: iso(now),
            thread: Some(payload.clone()),
            payload,
            ..Event::default()
        });
    }
    if let Some((target, policy)) = steer_target {
        let at = iso(jiff::Timestamp::now().as_millisecond().max(now));
        let selection_event = if selection_changed {
            thread.set("providerInstanceId", model_selection["instanceId"].clone());
            thread.set("modelSelection", model_selection.clone());
            thread.set("updatedAt", json!(at));
            let Ok(payload) = thread.encode() else {
                return Ok(Err(not_applied("a thread Rust cannot write exactly")));
            };
            Some(Event {
                kind: "thread.model-selection-updated",
                thread_id: thread_id.to_owned(),
                provider_instance_id: Some(instance.clone()),
                occurred_at: at.clone(),
                thread: Some(payload.clone()),
                payload,
                ..Event::default()
            })
        } else {
            None
        };
        return super::steer::restart(
            transaction,
            super::steer::Restart {
                thread_id,
                command_id,
                message,
                target,
                model_selection: &model_selection,
                cwd: &cwd,
                model_switch,
                intent: "steer",
                selection_event,
                policy,
                now: at,
            },
            events,
        );
    }
    let mut effects = Vec::new();
    // A thread seeded with its first message gets its title generated, unless it was named
    // before on purpose; so does one whose messages so far were only `/compact` or `/logout`,
    // unless someone named it.
    let seeds = match &message.title_seed {
        Some(seed) => {
            message_count(transaction, thread_id)? == 0
                && !title_set_before_first_message(&thread, seed)
        }
        None => false,
    };
    if !maintenance
        && (seeds
            || (message.created_by == "user"
                && thread.get("titleRenamed") != Some(&json!(true))
                && only_maintenance_history(transaction, thread_id)?))
    {
        if let Some(seed) = &message.title_seed {
            thread.set("title", json!(seed));
        }
        thread.set(
            "titleRegeneration",
            json!({ "requestId": command_id, "startedAt": iso(now) }),
        );
        thread.set("updatedAt", json!(iso(now)));
        let Ok(payload) = thread.encode() else {
            return Ok(Err(not_applied("a thread Rust cannot write exactly")));
        };
        events.push(Event {
            kind: "thread.metadata-updated",
            thread_id: thread_id.to_owned(),
            provider_instance_id: thread.provider_instance_id().map(str::to_owned),
            occurred_at: iso(now),
            thread: Some(payload.clone()),
            payload,
            ..Event::default()
        });
        effects.push(Effect {
            id: format!("effect:{command_id}:thread-title.generate"),
            request: json!({
                "type": "thread-title.generate",
                "kind": { "type": "initial", "messageId": message.message_id },
            }),
        });
    }
    let at = jiff::Timestamp::now().as_millisecond().max(now);
    let now = iso(at);
    let ordinal = runs.iter().map(ordinal_of).max().unwrap_or(0) + 1;
    let run_id = ids::run(thread_id, ordinal);
    // A user's message from a client releases the held queue.
    let sent_by_user = message.created_by == "user"
        && matches!(message.creation_source.as_str(), "web" | "mobile")
        && message.scheduled_task_id.is_none();
    let held = |run: &Map<String, Value>| run.get("queueHeld") == Some(&json!(true));
    let mut released = 0;
    if sent_by_user {
        for (run, _) in queued_messages.iter().filter(|(run, _)| held(run)) {
            events.push(control::hold_event(thread_id, run, false, &now));
            released += 1;
        }
    }
    if switching && (queue_behind.is_some() || message.prepare.is_some()) {
        return Ok(Err(not_applied(
            "a provider switch for a message that waits",
        )));
    }
    if let Some(behind) = queue_behind {
        if message.restart_continuation_of.is_some() {
            return Ok(Err(not_applied(
                "a restart continuation behind a run under way",
            )));
        }
        return queue(
            transaction,
            Queued {
                thread_id,
                message,
                behind,
                active,
                instance: &instance,
                model_selection: &model_selection,
                cwd: &cwd,
                run_id: &run_id,
                ordinal,
                driver: &driver,
                held: released == 0 && queued_messages.iter().any(|(run, _)| held(run)),
                park_on,
                position: queued_messages
                    .iter()
                    .map(|(run, _)| {
                        run.get("queuePosition")
                            .and_then(Value::as_i64)
                            .unwrap_or_else(|| ordinal_of(run))
                    })
                    .fold(0, i64::max)
                    + 1,
                now: &now,
                text,
                completion: delegated_completion
                    .as_ref()
                    .map(|(completion, _)| completion),
            },
            events,
            effects,
        );
    }
    if fresh && pending_fork.is_some() {
        return Ok(Err(Refusal::Dispatch(
            "A fresh session can't start while a fork or merge is still being applied.".to_owned(),
        )));
    }
    let switch = if switching {
        let switch = super::switch::read(transaction, thread_id, &instance)?;
        let target_id = match &switch.target {
            Some(target) => target["id"].as_str().unwrap_or_default().to_owned(),
            None => ids::provider_thread(&driver, &format!("pending:{run_id}")),
        };
        let prepared = match &message.switch {
            _ if switch.covered.is_empty() => None,
            Some(prepared) if prepared.matches(ordinal, &switch, &target_id) => Some(prepared),
            _ => {
                return Ok(Err(not_applied(
                    "a provider switch whose thread changed while its handoff was prepared",
                )));
            }
        };
        Some((switch, prepared))
    } else {
        None
    };
    // A side chat opened during its parent's first turn has no source run: the digest of the
    // parent's history is its whole context.
    let without_source = side_chat
        && pending_fork
            .as_ref()
            .is_some_and(|transfer| transfer["sourcePoint"]["runId"].is_null());
    if let Some(transfer) = pending_fork.as_ref().filter(|_| without_source)
        && transfer["sourceProviderInstanceId"].is_null()
    {
        return Ok(Err(Refusal::Dispatch(format!(
            "Pending fork transfer {} has no source provider.",
            transfer["id"].as_str().unwrap_or_default()
        ))));
    }
    let fork = match &pending_fork {
        None => None,
        Some(_) if without_source => None,
        Some(transfer) => {
            let source = match super::fork::source(transaction, transfer)? {
                Ok(source) => source,
                Err(cause) => return Ok(Err(Refusal::Dispatch(cause))),
            };
            let transfer_id = transfer["id"].as_str().unwrap_or_default();
            match &message.fork {
                Some(prepared) if prepared.native && !prepared.native_available => {
                    return Ok(Err(not_applied("a native fork")));
                }
                Some(prepared)
                    if prepared.ordinal == ordinal && prepared.transfer_id == transfer_id =>
                {
                    Some((transfer, source, prepared))
                }
                _ => {
                    return Ok(Err(not_applied(
                        "a fork whose source changed while its handoff was prepared",
                    )));
                }
            }
        }
    };
    // `switching` or a fork: the path that hands context over.
    let handing_over = switching || fork.is_some() || without_source;
    let target = match switch
        .as_ref()
        .and_then(|(switch, _)| switch.target.as_ref())
    {
        None => None,
        Some(target) => match schemas::provider_thread(target) {
            Some(decoded) => Some(decoded),
            None => {
                return Ok(Err(not_applied(
                    "a provider thread Rust cannot write back exactly",
                )));
            }
        },
    };
    let (provider_thread_id, mut provider_thread) = match active.or(target) {
        Some(mut reused) if switching => {
            // `ensuredProviderThread` on the selected instance.
            reused.insert("providerInstanceId".into(), json!(instance));
            if reused["providerSessionId"].is_null() {
                reused.insert(
                    "providerSessionId".into(),
                    json!(ids::provider_session(&instance, thread_id)),
                );
            }
            reused.insert("updatedAt".into(), json!(now));
            (reused["id"].as_str().unwrap_or_default().to_owned(), reused)
        }
        Some(mut reused) => {
            reused.insert("lastRunOrdinal".into(), json!(ordinal));
            reused.insert("updatedAt".into(), json!(now));
            (reused["id"].as_str().unwrap_or_default().to_owned(), reused)
        }
        None => {
            let id = ids::provider_thread(&driver, &format!("pending:{run_id}"));
            let payload = ordered(&[
                ("id", json!(id)),
                ("driver", json!(driver)),
                ("providerInstanceId", json!(instance)),
                (
                    "providerSessionId",
                    json!(ids::provider_session(&instance, thread_id)),
                ),
                ("appThreadId", json!(thread_id)),
                ("ownerNodeId", Value::Null),
                ("nativeThreadRef", Value::Null),
                ("nativeConversationHeadRef", Value::Null),
                ("status", json!("not_loaded")),
                ("firstRunOrdinal", json!(ordinal)),
                ("lastRunOrdinal", json!(ordinal)),
                ("handoffIds", json!([])),
                ("forkedFrom", Value::Null),
                ("createdAt", json!(now)),
                ("updatedAt", json!(now)),
            ]);
            (id, payload)
        }
    };
    if provider_thread["providerSessionId"].is_null() {
        return Ok(Err(not_applied("a provider thread without a session")));
    }
    // `shouldPrepareLegacyImportHandoff`: an imported transcript, handed to the first turn.
    let legacy = if handing_over || fresh {
        None
    } else {
        match (
            super::imported::need(transaction, thread_id)?,
            &message.import,
        ) {
            (None, _) => None,
            (Some(_), Some(prepared))
                if prepared.ordinal == ordinal && prepared.target == provider_thread_id =>
            {
                Some(prepared.handoff.clone())
            }
            (Some(_), _) => {
                return Ok(Err(not_applied(
                    "an imported thread that changed while its handoff was prepared",
                )));
            }
        }
    };
    if let Some(legacy) = &legacy
        && let Some(Value::Array(ids)) = provider_thread.get_mut("handoffIds")
    {
        ids.push(legacy["id"].clone());
    }
    let provider_thread_session = provider_thread["providerSessionId"]
        .as_str()
        .map(str::to_owned);
    let handoff = switch
        .as_ref()
        .and_then(|(_, prepared)| prepared.as_ref())
        .map(|prepared| prepared.handoff.clone())
        .or_else(|| {
            fork.as_ref()
                .filter(|(_, _, prepared)| !prepared.native)
                .map(|(_, _, prepared)| prepared.handoff.clone())
        });
    // A side chat's first message also carries what its parent did since the fork point.
    let side_chat_handoff = match pending_fork.as_ref().filter(|_| side_chat) {
        Some(transfer) => Some(super::side_chat::prepare(
            transaction,
            super::side_chat::Prepare {
                thread_id,
                transfer,
                target_run_id: &run_id,
                to_provider_thread_id: &provider_thread_id,
                to_provider_instance_id: &instance,
                created_at: &now,
            },
        )?),
        None => None,
    };
    // `portableForkContext`: what the fork transfer resolves to.
    let fork_context = fork
        .as_ref()
        .filter(|(_, _, prepared)| !prepared.native)
        .map(|(_, _, prepared)| &prepared.handoff)
        .or(side_chat_handoff.as_ref().filter(|_| without_source));
    if handing_over {
        let status = if provider_thread["status"] == "error" {
            "error"
        } else {
            "active"
        };
        provider_thread.insert("status".into(), json!(status));
        if provider_thread
            .get("firstRunOrdinal")
            .is_none_or(Value::is_null)
        {
            provider_thread.insert("firstRunOrdinal".into(), json!(ordinal));
        }
        provider_thread.insert("lastRunOrdinal".into(), json!(ordinal));
        if let Some(Value::Array(ids)) = provider_thread.get_mut("handoffIds") {
            // The fork's, the side chat's, then a provider switch's.
            let fork_handoff = fork
                .as_ref()
                .filter(|(_, _, prepared)| !prepared.native)
                .map(|(_, _, prepared)| &prepared.handoff);
            let switch_handoff = switch
                .as_ref()
                .and_then(|(_, prepared)| prepared.as_ref())
                .map(|prepared| &prepared.handoff);
            for handoff in [fork_handoff, side_chat_handoff.as_ref(), switch_handoff]
                .into_iter()
                .flatten()
            {
                ids.push(handoff["id"].clone());
            }
        }
        provider_thread.insert("updatedAt".into(), json!(now));
    }
    let attempt_id = ids::run_attempt(&run_id, 1);
    let root_node_id = ids::root_node(&run_id);
    let scope_id = ids::root_scope(thread_id);
    let run_scoped = |kind: &'static str, payload: Map<String, Value>| Event {
        kind,
        thread_id: thread_id.to_owned(),
        run_id: Some(run_id.clone()),
        node_id: Some(root_node_id.clone()),
        provider_instance_id: instance_value.clone(),
        occurred_at: now.clone(),
        thread: None,
        payload,
        ..Event::default()
    };
    let run_event = |kind: &'static str, payload: Map<String, Value>| Event {
        kind,
        thread_id: thread_id.to_owned(),
        run_id: Some(run_id.clone()),
        provider_instance_id: instance_value.clone(),
        occurred_at: now.clone(),
        payload,
        ..Event::default()
    };
    // The fork transfer resolves to the handoff before the provider thread takes it.
    let resolving = match (&fork, pending_fork.as_ref().filter(|_| without_source)) {
        (Some((transfer, _, prepared)), _) => Some((*transfer, prepared.native)),
        (None, Some(transfer)) => Some((transfer, false)),
        (None, None) => None,
    };
    let fork_context_id = fork_context.map_or(Value::Null, |handoff| handoff["id"].clone());
    let fork_transfer = |status: &str| {
        resolving.and_then(|(transfer, native)| {
            let mut changes = vec![
                ("targetProviderInstanceId", json!(instance)),
                ("targetRunId", json!(run_id)),
                ("status", json!(status)),
                (
                    "resolution",
                    json!({
                        "strategy": "portable_context",
                        "contextHandoffId": fork_context_id,
                    }),
                ),
                ("error", Value::Null),
                ("updatedAt", json!(now)),
            ];
            if status == "consumed" {
                changes.push(("consumedAt", json!(now)));
            }
            if native {
                return (status == "resolved_portable").then(|| {
                    let mut payload = (*transfer).clone();
                    payload.insert("targetProviderInstanceId".into(), json!(instance));
                    payload.insert("targetRunId".into(), json!(run_id));
                    payload.insert("updatedAt".into(), json!(now));
                    run_event("context-transfer.updated", payload)
                });
            }
            let mut payload = (*transfer).clone();
            for (key, value) in changes {
                payload.insert(key.to_owned(), value);
            }
            Some(run_event("context-transfer.updated", payload))
        })
    };
    events.extend(fork_transfer("resolved_portable"));
    events.push(Event {
        kind: "provider-thread.updated",
        thread_id: thread_id.to_owned(),
        // The path that hands context over names no driver.
        driver: (!handing_over).then(|| driver.clone()),
        provider_instance_id: instance_value.clone(),
        occurred_at: now.clone(),
        payload: provider_thread,
        ..Event::default()
    });
    if let Some(legacy) = &legacy {
        events.push(run_event(
            "context-handoff.updated",
            legacy.as_object().cloned().unwrap_or_default(),
        ));
    }
    if let Some((_, _, prepared)) = &fork
        && !prepared.native
    {
        events.push(run_event(
            "context-handoff.updated",
            prepared.handoff.as_object().cloned().unwrap_or_default(),
        ));
    }
    if let Some(side_chat_handoff) = &side_chat_handoff {
        events.push(run_event(
            "context-handoff.updated",
            side_chat_handoff.as_object().cloned().unwrap_or_default(),
        ));
    }
    if let Some((switch, Some(prepared))) = &switch {
        #[expect(
            clippy::expect_used,
            reason = "the prepared switch requires covered runs, which read only builds when latest exists"
        )]
        let latest = switch.latest.as_ref().expect("covered runs have a latest");
        let base_point = match &switch.target_last {
            Some(run) => super::switch::source_point(transaction, thread_id, run)?,
            None => Value::Null,
        };
        let resolution = if prepared.handoff["strategy"] == "full_thread_summary" {
            "portable_context"
        } else {
            "delta_context"
        };
        let transfer = ordered(&[
            ("id", prepared.transfer_id.clone()),
            ("type", json!("provider_handoff")),
            ("sourceThreadId", json!(thread_id)),
            ("targetThreadId", json!(thread_id)),
            (
                "sourcePoint",
                super::switch::source_point(transaction, thread_id, latest)?,
            ),
            ("basePoint", base_point),
            (
                "sourceProviderInstanceId",
                latest["providerInstanceId"].clone(),
            ),
            ("targetProviderInstanceId", json!(instance)),
            ("targetRunId", json!(run_id)),
            ("status", json!("consumed")),
            (
                "resolution",
                json!({ "strategy": resolution, "contextHandoffId": prepared.handoff["id"] }),
            ),
            ("createdBy", json!(message.created_by)),
            ("error", Value::Null),
            ("createdAt", json!(now)),
            ("updatedAt", json!(now)),
            ("consumedAt", json!(now)),
        ]);
        events.push(run_event("context-transfer.created", transfer));
        events.push(run_event(
            "context-handoff.updated",
            prepared.handoff.as_object().cloned().unwrap_or_default(),
        ));
    }
    events.push(run_scoped(
        "run.created",
        ordered(&[
            ("id", json!(run_id)),
            ("threadId", json!(thread_id)),
            ("ordinal", json!(ordinal)),
            ("providerInstanceId", json!(instance)),
            ("modelSelection", model_selection.clone()),
            ("providerThreadId", json!(provider_thread_id)),
            ("userMessageId", json!(message.message_id)),
            ("rootNodeId", json!(root_node_id)),
            ("activeAttemptId", json!(attempt_id)),
            (
                "status",
                json!(if message.prepare.is_some() {
                    "preparing"
                } else {
                    "starting"
                }),
            ),
            ("queuePosition", Value::Null),
            ("requestedAt", json!(now)),
            ("startedAt", Value::Null),
            ("completedAt", Value::Null),
            ("checkpointId", Value::Null),
            (
                "contextHandoffId",
                handoff
                    .as_ref()
                    .or(legacy.as_ref())
                    .map_or(Value::Null, |handoff| handoff["id"].clone()),
            ),
            (
                "workspacePreparation",
                message.prepare.clone().unwrap_or(Value::Null),
            ),
        ]),
    ));
    if message.prepare.is_none()
        && let Some(run) = events.last_mut()
    {
        run.payload.shift_remove("workspacePreparation");
    }
    // `wakeWorkStartedAt`: a continuation, such as the wake run of background work, counts its
    // work from when the run before it started, and so does an agent's message to a thread that
    // runs a task it delegated.
    let mut changes = Vec::new();
    if let Some(source) = &message.restart_continuation_of {
        changes.push(("restartContinuationOfRunId", json!(source)));
    }
    if let Some(source) = &message.manual_continuation_of {
        changes.push(("manualContinuationOfRunId", json!(source)));
    }
    if let Some(source) = &message.usage_limit_continuation_of {
        changes.push(("usageLimitContinuationOfRunId", json!(source)));
    }
    let wakes = message.restart_continuation_of.is_some()
        || message.notification.is_some()
        || message.delegated_completion.is_some()
        || (agent_sent(message) && delegated_to_sender(transaction, thread_id, message)?);
    if wakes && let Some(started) = previous_work_started_at(&runs) {
        changes.push(("workStartedAt", started));
    }
    if !changes.is_empty()
        && let Some(run) = events.last_mut()
    {
        run.payload = schemas::with(&run.payload, &changes, schemas::RUN);
    }
    if fresh && let Some(run) = events.last_mut() {
        run.payload = schemas::with(&run.payload, &[("freshContext", json!(true))], schemas::RUN);
    }
    if let Some(transfer) = &superseded_fork {
        events.push(run_event(
            "context-transfer.updated",
            super::fork::superseded(transfer, &now),
        ));
    }
    events.push(run_scoped(
        "run-attempt.created",
        ordered(&[
            ("id", json!(attempt_id)),
            ("runId", json!(run_id)),
            ("attemptOrdinal", json!(1)),
            ("rootNodeId", json!(root_node_id)),
            ("providerInstanceId", json!(instance)),
            ("providerThreadId", json!(provider_thread_id)),
            ("providerTurnId", Value::Null),
            ("reason", json!("initial")),
            ("status", json!("pending")),
            ("startedAt", Value::Null),
            ("completedAt", Value::Null),
        ]),
    ));
    events.push(run_scoped(
        "node.updated",
        ordered(&[
            ("id", json!(root_node_id)),
            ("threadId", json!(thread_id)),
            ("runId", json!(run_id)),
            ("parentNodeId", Value::Null),
            ("rootNodeId", json!(root_node_id)),
            ("kind", json!("root_turn")),
            ("status", json!("pending")),
            ("countsForRun", json!(true)),
            ("providerThreadId", json!(provider_thread_id)),
            ("providerTurnId", Value::Null),
            ("nativeItemRef", Value::Null),
            ("runtimeRequestId", Value::Null),
            (
                "checkpointScopeId",
                // A preparing run gets its scope when its workspace is ready.
                if message.prepare.is_some() {
                    Value::Null
                } else {
                    json!(scope_id)
                },
            ),
            ("startedAt", Value::Null),
            ("completedAt", Value::Null),
        ]),
    ));
    let scope = run_scoped(
        "checkpoint-scope.created",
        ordered(&[
            ("id", json!(scope_id)),
            ("threadId", json!(thread_id)),
            ("runId", json!(run_id)),
            ("nodeId", json!(root_node_id)),
            ("parentScopeId", Value::Null),
            ("providerThreadId", json!(provider_thread_id)),
            ("kind", json!("root_run")),
            ("ordinalWithinParent", json!(0)),
            ("advancesAppRunCount", json!(true)),
            ("cwd", json!(cwd)),
            ("createdAt", json!(now)),
        ]),
    );
    if message.prepare.is_none() {
        events.push(scope);
    }
    // A side chat's "Context from" divider already marks its copied context.
    if let Some(handoff) = handoff.as_ref().filter(|_| !side_chat || switch.is_some()) {
        // The handoff's row, ahead of the message: a fork's names its source run.
        let (covered, title) = match (&switch, &fork) {
            (_, Some((_, source, _))) => (vec![source.run.clone()], "Fork context"),
            (Some((switch, _)), None) => (switch.covered.clone(), "Provider handoff"),
            (None, None) => (Vec::new(), "Provider handoff"),
        };
        let mut from_instances: Vec<Value> = Vec::new();
        let mut from_models: Vec<Value> = Vec::new();
        for run in &covered {
            let instance = &run["providerInstanceId"];
            if !from_instances.contains(instance) {
                from_instances.push(instance.clone());
            }
            let selection = &run["modelSelection"];
            match from_models.iter().position(|model| {
                model["instanceId"] == selection["instanceId"]
                    && model["model"] == selection["model"]
            }) {
                // A `Map` keeps the first key's place and the last value.
                Some(at) => from_models[at] = selection.clone(),
                None => from_models.push(selection.clone()),
            }
        }
        events.push(run_scoped(
            "turn-item.updated",
            ordered(&[
                (
                    "id",
                    json!(ids::run_signal_item(
                        &run_id,
                        &format!(
                            "context-handoff:{}",
                            handoff["id"].as_str().unwrap_or_default()
                        )
                    )),
                ),
                ("threadId", json!(thread_id)),
                ("runId", json!(run_id)),
                ("nodeId", json!(root_node_id)),
                ("providerThreadId", json!(provider_thread_id)),
                ("providerTurnId", Value::Null),
                ("nativeItemRef", Value::Null),
                ("parentItemId", Value::Null),
                ("ordinal", json!(0)),
                ("status", json!("completed")),
                ("title", json!(title)),
                ("startedAt", json!(now)),
                ("completedAt", json!(now)),
                ("updatedAt", json!(now)),
                ("type", json!("handoff")),
                ("contextHandoffId", handoff["id"].clone()),
                (
                    "fromProviderThreadIds",
                    handoff["fromProviderThreadIds"].clone(),
                ),
                ("toProviderThreadId", handoff["toProviderThreadId"].clone()),
                ("fromProviderInstanceIds", json!(from_instances)),
                ("toProviderInstanceId", json!(instance)),
                ("fromModelSelections", json!(from_models)),
                ("toModel", model_selection["model"].clone()),
                ("strategy", handoff["strategy"].clone()),
                ("summary", handoff["summaryText"].clone()),
            ]),
        ));
    }
    let mut sent = vec![
        ("createdBy", json!(message.created_by)),
        ("creationSource", json!(message.creation_source)),
    ];
    if let Some(task) = &message.scheduled_task_id {
        sent.push(("scheduledTaskId", json!(task)));
        // A launch's message names the launch's model; any other names none, so it runs on the
        // thread's pick when it starts.
        if message.prepare.is_none() {
            sent.push(("followsThreadSelection", json!(true)));
        }
    }
    events.push(run_scoped(
        "message.updated",
        ordered(
            &[
                sent.as_slice(),
                &[
                    ("id", json!(message.message_id)),
                    ("threadId", json!(thread_id)),
                    ("runId", json!(run_id)),
                    ("nodeId", json!(root_node_id)),
                    ("role", json!("user")),
                    ("text", json!(stored_text)),
                    ("attachments", json!(message.attachments)),
                    ("streaming", json!(false)),
                    ("createdAt", json!(now)),
                    ("updatedAt", json!(now)),
                ],
            ]
            .concat(),
        ),
    ));
    let sender = message
        .sender_thread_id
        .as_ref()
        .map(|sender| json!(sender));
    if let Some(stored) = events.last_mut() {
        message_with_sender(&mut stored.payload, sender.as_ref());
        crate::composer_context::insert(&mut stored.payload, message.context.as_ref());
    }
    if let Some((completion, _)) = &delegated_completion
        && let Some(stored) = events.last_mut()
    {
        // The schema writes it last.
        stored
            .payload
            .insert("delegatedCompletion".into(), completion.clone());
    }
    if let Some(notification) = &stored_notification
        && let Some(stored) = events.last_mut()
    {
        // The schema writes it first.
        stored
            .payload
            .shift_insert(0, "notification".into(), notification.clone());
    }
    events.push(run_scoped(
        "turn-item.updated",
        ordered(&[
            ("id", json!(ids::message_item(&message.message_id))),
            ("threadId", json!(thread_id)),
            ("runId", json!(run_id)),
            ("nodeId", json!(root_node_id)),
            ("providerThreadId", json!(provider_thread_id)),
            ("providerTurnId", Value::Null),
            ("nativeItemRef", Value::Null),
            ("parentItemId", Value::Null),
            // `normalizeEvents` gives it its place in the run's range.
            ("ordinal", json!(0)),
            ("status", json!("completed")),
            ("title", Value::Null),
            ("startedAt", json!(now)),
            ("completedAt", json!(now)),
            ("updatedAt", json!(now)),
            ("createdBy", json!(message.created_by)),
            ("creationSource", json!(message.creation_source)),
            ("type", json!("user_message")),
            ("messageId", json!(message.message_id)),
            (
                "scheduledTaskId",
                message
                    .scheduled_task_id
                    .as_ref()
                    .map_or(Value::Null, |task| json!(task)),
            ),
            (
                "freshContext",
                if fresh { json!(true) } else { Value::Null },
            ),
            ("inputIntent", json!("turn_start")),
            ("text", json!(stored_text)),
            ("attachments", json!(message.attachments)),
            (
                "modelSwitch",
                if handoff.is_some() {
                    Value::Null
                } else {
                    model_switch
                },
            ),
        ]),
    ));
    if let Some(item) = events.last_mut() {
        for key in ["scheduledTaskId", "freshContext", "modelSwitch"] {
            if item.payload.get(key).is_some_and(Value::is_null) {
                item.payload.shift_remove(key);
            }
        }
        item_with_sender(&mut item.payload, sender.as_ref());
        crate::composer_context::insert(&mut item.payload, message.context.as_ref());
    }
    // `notificationTurnItem`: an automatic message's item shows its notice instead.
    if let Some(Value::Object(notification)) = &stored_notification
        && let Some(item) = events.last_mut()
    {
        notification_item(&mut item.payload, notification);
    }
    if let Some((completion, _)) = &delegated_completion
        && let Some(notice) = crate::threads::delegation::completion::wake_notification(
            transaction,
            thread_id,
            completion,
        )?
        && let Some(item) = events.last_mut()
    {
        notification_item(&mut item.payload, &notice);
    }
    // The fork's transfer is consumed with the message that carried it.
    events.extend(fork_transfer("consumed"));
    if message.prepare.is_some() {
        events.push(run_scoped(
            "turn-item.updated",
            ordered(&[
                (
                    "id",
                    json!(ids::provider_item(
                        &driver,
                        &format!("workspace-preparation:{run_id}")
                    )),
                ),
                ("threadId", json!(thread_id)),
                ("runId", json!(run_id)),
                ("nodeId", json!(root_node_id)),
                ("providerThreadId", json!(provider_thread_id)),
                ("providerTurnId", Value::Null),
                ("nativeItemRef", Value::Null),
                ("parentItemId", Value::Null),
                ("ordinal", json!(0)),
                ("status", json!("running")),
                ("title", json!(WORKSPACE_PREPARATION_INPUT)),
                ("startedAt", json!(now)),
                ("completedAt", Value::Null),
                ("updatedAt", json!(now)),
                ("type", json!("command_execution")),
                ("input", json!(WORKSPACE_PREPARATION_INPUT)),
            ]),
        ));
    } else {
        if switching {
            // `create_with_handoff` releases the live sessions of other instances. Upstream keeps
            // one that runs background work; own mode reads that work from the projection, for
            // the thread as a whole.
            let background = crate::threads::records::read(transaction, thread_id)?.background_work;
            let reason = "Provider or model selection changed.";
            for session in crate::threads::records::bound_sessions(transaction, thread_id)?
                .iter()
                .filter(|session| {
                    session.provider_instance_id != instance
                        && session.status != "stopped"
                        && session.status != "error"
                })
                .filter(|_| !background)
            {
                events.push(crate::threads::decide::detached_event(
                    thread_id, session, &now, reason,
                ));
                effects.push(crate::threads::decide::detach_effect(
                    command_id, session, reason, false,
                ));
            }
        }
        if fresh {
            // The other instances' live sessions after a switch, and the session of the active
            // provider thread when it hosts one native thread (`sessionsReleasedByFreshContext`).
            let active_session = dispatched
                .as_ref()
                .and_then(|thread| thread.get("providerSessionId"))
                .and_then(Value::as_str);
            let live = |session: &&crate::threads::records::BoundSession| {
                session.status != "stopped" && session.status != "error"
            };
            let bound = crate::threads::records::bound_sessions(transaction, thread_id)?;
            let mut released: Vec<&crate::threads::records::BoundSession> = Vec::new();
            for session in bound
                .iter()
                .filter(live)
                .filter(|session| instance_changed && session.provider_instance_id != instance)
                .chain(bound.iter().filter(live).filter(|session| {
                    Some(session.id.as_str()) == active_session && !session.hosts_many_threads
                }))
            {
                if !released.iter().any(|kept| kept.id == session.id) {
                    released.push(session);
                }
            }
            if crate::threads::records::ends_background_work(
                transaction,
                thread_id,
                released.iter().map(|session| &*session.id),
            )? {
                // A schedule has nobody to wait or press Stop, so it leaves the session running.
                if message.scheduled_task_id.is_some() {
                    released.clear();
                } else {
                    return Ok(Err(Refusal::Dispatch(
                        "The current session is still running background agents or commands, and a fresh session would end them. Wait for them to finish, or press Stop, then send the message again.".to_owned(),
                    )));
                }
            }
            let new_session = provider_thread_session.as_deref();
            for session in released
                .into_iter()
                .filter(|session| Some(session.id.as_str()) != new_session)
            {
                events.push(crate::threads::decide::detached_event(
                    thread_id,
                    session,
                    &now,
                    FRESH_CONTEXT_DETACH_REASON,
                ));
                effects.push(crate::threads::decide::detach_effect(
                    command_id,
                    session,
                    FRESH_CONTEXT_DETACH_REASON,
                    false,
                ));
            }
        }
        effects.push(Effect {
            id: format!("effect:{command_id}:provider-turn.start:{run_id}"),
            request: json!({ "type": "provider-turn.start", "runId": run_id }),
        });
    }
    Ok(Ok(Plan {
        events,
        effects,
        ..Plan::default()
    }))
}

/// A message that queues behind the run under way.
struct Queued<'a> {
    driver: &'a str,
    thread_id: &'a str,
    message: &'a Message,
    behind: &'a Map<String, Value>,
    /// The thread's active provider thread, decoded.
    active: Option<Map<String, Value>>,
    instance: &'a str,
    model_selection: &'a Value,
    cwd: &'a str,
    run_id: &'a str,
    ordinal: i64,
    /// The queue is held and the message does not release it.
    held: bool,
    /// `steerWhenReadyRunId`.
    park_on: Option<String>,
    position: i64,
    now: &'a str,
    /// The text it stores: a delegated wake's reports its tasks' results.
    text: &'a str,
    /// A delegated wake's `delegatedCompletion`.
    completion: Option<&'a Value>,
}

/// The queue branch of `dispatchMessage`: the run waits, with its attempt, root node, checkpoint
/// scope and message, and no turn item until it starts (`queue`).
fn queue(
    transaction: &Transaction<'_>,
    queued: Queued<'_>,
    mut events: Vec<Event>,
    effects: Vec<Effect>,
) -> rusqlite::Result<Result<Plan, Refusal>> {
    let Queued {
        thread_id,
        message,
        behind,
        active,
        instance,
        model_selection,
        cwd,
        run_id,
        ordinal,
        driver,
        held,
        park_on,
        position,
        now,
        text,
        completion,
    } = queued;
    // A fresh run reserves a provider thread of its own.
    let reserved = message.fresh_context.then(|| {
        ordered(&[
            (
                "id",
                json!(ids::provider_thread(driver, &format!("pending:{run_id}"))),
            ),
            ("driver", json!(driver)),
            ("providerInstanceId", json!(instance)),
            ("providerSessionId", Value::Null),
            ("appThreadId", json!(thread_id)),
            ("ownerNodeId", Value::Null),
            ("nativeThreadRef", Value::Null),
            ("nativeConversationHeadRef", Value::Null),
            ("status", json!("not_loaded")),
            ("firstRunOrdinal", Value::Null),
            ("lastRunOrdinal", Value::Null),
            ("handoffIds", json!([])),
            ("forkedFrom", Value::Null),
            ("createdAt", json!(now)),
            ("updatedAt", json!(now)),
        ])
    });
    let provider_thread = match (&reserved, active) {
        (Some(reserved), _) => Some(reserved.clone()),
        (None, Some(active)) => Some(active),
        (None, None) => match behind.get("providerThreadId").and_then(Value::as_str) {
            Some(id) => control::provider_thread(transaction, id)?,
            None => None,
        },
    };
    let Some(provider_thread) = provider_thread else {
        return Ok(Err(not_applied(
            "a message queued behind a run without a provider thread",
        )));
    };
    if provider_thread["providerInstanceId"].as_str() != Some(instance) {
        return Ok(Err(not_applied("a message queued for another provider")));
    }
    // `ensureQueuedMessages`, from the session the provider thread runs in.
    if let Some(session_id) = provider_thread["providerSessionId"].as_str() {
        let queues: Option<Option<bool>> = transaction
            .prepare_cached(
                "SELECT json_extract(payload_json, '$.capabilities.turns.supportsQueuedMessages') \
                 FROM orchestration_v2_projection_provider_sessions WHERE provider_session_id = ?1",
            )?
            .query_row([session_id], |row| row.get(0))
            .optional()?;
        if queues == Some(Some(false)) {
            return Ok(Err(not_applied(
                "a queued message to a provider that takes none",
            )));
        }
    }
    let provider_thread_id = provider_thread["id"].as_str().unwrap_or_default();
    let attempt_id = ids::run_attempt(run_id, 1);
    let root_node_id = ids::root_node(run_id);
    let scope_id = ids::root_scope(thread_id);
    // A run behind one still preparing its workspace gets its scope when it starts.
    let scoped = behind.get("status").and_then(Value::as_str) != Some("preparing");
    let run_scoped = |kind: &'static str, payload: Map<String, Value>| Event {
        kind,
        thread_id: thread_id.to_owned(),
        run_id: Some(run_id.to_owned()),
        node_id: Some(root_node_id.clone()),
        provider_instance_id: Some(instance.to_owned()),
        occurred_at: now.to_owned(),
        payload,
        ..Event::default()
    };
    let mut run = vec![
        ("id", json!(run_id)),
        ("threadId", json!(thread_id)),
        ("ordinal", json!(ordinal)),
        ("providerInstanceId", json!(instance)),
        ("modelSelection", model_selection.clone()),
        ("providerThreadId", json!(provider_thread_id)),
        ("userMessageId", json!(message.message_id)),
        ("rootNodeId", json!(root_node_id)),
        ("activeAttemptId", json!(attempt_id)),
        ("status", json!("queued")),
        ("queuePosition", json!(position)),
    ];
    if held {
        run.push(("queueHeld", json!(true)));
    }
    if message.explicit_queue {
        run.push(("explicitQueue", json!(true)));
    }
    if let Some(target) = &park_on {
        run.push(("steerWhenReadyRunId", json!(target)));
    }
    run.extend([
        ("requestedAt", json!(now)),
        ("startedAt", Value::Null),
        ("completedAt", Value::Null),
        ("checkpointId", Value::Null),
        ("contextHandoffId", Value::Null),
    ]);
    if message.fresh_context {
        run.push(("freshContext", json!(true)));
    }
    if let Some(reserved) = reserved {
        events.push(Event {
            kind: "provider-thread.updated",
            thread_id: thread_id.to_owned(),
            provider_instance_id: Some(instance.to_owned()),
            occurred_at: now.to_owned(),
            payload: reserved,
            ..Event::default()
        });
    }
    events.push(run_scoped("run.created", ordered(&run)));
    events.push(run_scoped(
        "run-attempt.created",
        ordered(&[
            ("id", json!(attempt_id)),
            ("runId", json!(run_id)),
            ("attemptOrdinal", json!(1)),
            ("rootNodeId", json!(root_node_id)),
            ("providerInstanceId", json!(instance)),
            ("providerThreadId", json!(provider_thread_id)),
            ("providerTurnId", Value::Null),
            ("reason", json!("initial")),
            ("status", json!("pending")),
            ("startedAt", Value::Null),
            ("completedAt", Value::Null),
        ]),
    ));
    events.push(run_scoped(
        "node.updated",
        ordered(&[
            ("id", json!(root_node_id)),
            ("threadId", json!(thread_id)),
            ("runId", json!(run_id)),
            ("parentNodeId", Value::Null),
            ("rootNodeId", json!(root_node_id)),
            ("kind", json!("root_turn")),
            ("status", json!("pending")),
            ("countsForRun", json!(true)),
            ("providerThreadId", json!(provider_thread_id)),
            ("providerTurnId", Value::Null),
            ("nativeItemRef", Value::Null),
            ("runtimeRequestId", Value::Null),
            (
                "checkpointScopeId",
                if scoped { json!(scope_id) } else { Value::Null },
            ),
            ("startedAt", Value::Null),
            ("completedAt", Value::Null),
        ]),
    ));
    if scoped {
        events.push(run_scoped(
            "checkpoint-scope.created",
            ordered(&[
                ("id", json!(scope_id)),
                ("threadId", json!(thread_id)),
                ("runId", json!(run_id)),
                ("nodeId", json!(root_node_id)),
                ("parentScopeId", Value::Null),
                ("providerThreadId", json!(provider_thread_id)),
                ("kind", json!("root_run")),
                ("ordinalWithinParent", json!(0)),
                ("advancesAppRunCount", json!(true)),
                ("cwd", json!(cwd)),
                ("createdAt", json!(now)),
            ]),
        ));
    }
    events.push(run_scoped(
        "message.updated",
        ordered(&[
            ("createdBy", json!(message.created_by)),
            ("creationSource", json!(message.creation_source)),
            (
                "scheduledTaskId",
                message
                    .scheduled_task_id
                    .as_ref()
                    .map_or(Value::Null, |task| json!(task)),
            ),
            // It names no model, so it runs on the thread's pick when it starts.
            ("followsThreadSelection", json!(true)),
            ("id", json!(message.message_id)),
            ("threadId", json!(thread_id)),
            ("runId", json!(run_id)),
            ("nodeId", json!(root_node_id)),
            ("role", json!("user")),
            ("text", json!(text)),
            ("attachments", json!(message.attachments)),
            ("streaming", json!(false)),
            ("createdAt", json!(now)),
            ("updatedAt", json!(now)),
        ]),
    ));
    if let Some(stored) = events.last_mut() {
        if stored
            .payload
            .get("scheduledTaskId")
            .is_some_and(Value::is_null)
        {
            stored.payload.shift_remove("scheduledTaskId");
        }
        let sender = message
            .sender_thread_id
            .as_ref()
            .map(|sender| json!(sender));
        message_with_sender(&mut stored.payload, sender.as_ref());
        crate::composer_context::insert(&mut stored.payload, message.context.as_ref());
        // The queue needs the watch identity to discard a wake after that watch ends.
        if let Some(notification) = &message.notification
            && notification["source"]["kind"] == "monitor"
        {
            stored
                .payload
                .shift_insert(0, "notification".into(), notification.clone());
        }
        // `followsCurrentConversation`: a delegated wake runs on the thread's pick anyway.
        if let Some(completion) = completion {
            stored.payload.shift_remove("followsThreadSelection");
            stored
                .payload
                .insert("delegatedCompletion".into(), completion.clone());
        }
    }
    Ok(Ok(Plan {
        events,
        effects,
        ..Plan::default()
    }))
}

/// The turn capabilities of the session a run's provider thread runs in.
pub(crate) fn session_turn_capabilities(
    transaction: &Transaction<'_>,
    run: &Map<String, Value>,
) -> rusqlite::Result<Value> {
    let capabilities: Option<String> = transaction
        .prepare_cached(
            "SELECT json_extract(session.payload_json, '$.capabilities.turns') \
             FROM orchestration_v2_projection_provider_threads AS thread \
             JOIN orchestration_v2_projection_provider_sessions AS session \
               ON session.provider_session_id = thread.provider_session_id \
             WHERE thread.provider_thread_id = ?1",
        )?
        .query_row(
            [run.get("providerThreadId")
                .and_then(Value::as_str)
                .unwrap_or_default()],
            |row| row.get(0),
        )
        .optional()?
        .flatten();
    Ok(capabilities
        .and_then(|capabilities| serde_json::from_str(&capabilities).ok())
        .unwrap_or(Value::Null))
}

/// `onlyMaintenanceHistory`: the thread has user messages, and each is `/compact` or `/logout`.
fn only_maintenance_history(
    transaction: &Transaction<'_>,
    thread_id: &str,
) -> rusqlite::Result<bool> {
    let mut statement = transaction.prepare_cached(
        "SELECT json_extract(payload_json, '$.text'), json_extract(payload_json, '$.attachments') \
         FROM orchestration_v2_projection_messages WHERE thread_id = ?1 AND role = 'user'",
    )?;
    let mut rows = statement.query([thread_id])?;
    let mut any = false;
    while let Some(row) = rows.next()? {
        let text: Option<String> = row.get(0)?;
        let attachments: Option<String> = row.get(1)?;
        let attachments: Vec<Value> = attachments
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        if !super::commands::is_maintenance(text.as_deref().unwrap_or_default(), &attachments) {
            return Ok(false);
        }
        any = true;
    }
    Ok(any)
}

/// `getMessageCount`.
fn message_count(transaction: &Transaction<'_>, thread_id: &str) -> rusqlite::Result<i64> {
    transaction
        .prepare_cached(
            "SELECT COUNT(*) FROM orchestration_v2_projection_messages WHERE thread_id = ?1",
        )?
        .query_row([thread_id], |row| row.get(0))
}

/// `hasTitleSetBeforeFirstMessage`: a title other than the seed, chosen before the first
/// message, stays.
fn title_set_before_first_message(thread: &Thread, seed: &str) -> bool {
    if thread.get("titleRenamed") == Some(&json!(true)) {
        return true;
    }
    let title = js_trim(thread.text("title").unwrap_or_default());
    let placeholder = title.rsplit_once(" thread ").is_some_and(|(_, number)| {
        !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit())
    });
    !thread.has("forkedFrom")
        && thread
            .get("lineage")
            .and_then(|lineage| lineage.get("sideChat"))
            != Some(&json!(true))
        && !title.is_empty()
        && title != "New thread"
        && !placeholder
        && title != js_trim(seed)
}

#[cfg(test)]
pub(crate) mod tests;
