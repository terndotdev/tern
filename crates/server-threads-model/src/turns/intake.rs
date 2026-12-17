//! `thread.create` and `message.dispatch` decisions without I/O (`Orchestrator.ts`'s
//! `dispatchThreadCreate`, `dispatchMessage`, `resolveDeliveryIntent`,
//! `resolveMessageDispatchIntent`, `modelSwitchSince`, and `usageLimitContinuation`): the events
//! and effects a command commits, or why it is refused, from the state `tern-server-threads` reads
//! in its transaction.

use std::collections::HashSet;

use serde_json::{Map, Value, json};
use tern_server_projection_model::thread::Thread;
use tern_server_wire::schema::js_trim;
use tern_server_wire::time::{iso, parse_millis};

use super::commands;
use super::schemas::ordered;
use super::selection::selections_equal;
use super::steer::{
    Facts as SteerProviderFacts, Policy, attachments_need_restart, selection_change,
    steering_execution,
};
use crate::threads::decide::limit_recovery_with;
use crate::threads::plan::{Event, Plan, Refusal};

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

/// Why a fresh run detaches the session it leaves.
pub const FRESH_CONTEXT_DETACH_REASON: &str = "Started a fresh session.";

/// `WORKSPACE_PREPARATION_INPUT`: the command a preparing run shows.
pub const WORKSPACE_PREPARATION_INPUT: &str = "Preparing workspace";

/// `OrchestratorSubagentThreadReadOnlyError`'s message.
pub const SUBAGENT_READ_ONLY: &str = "This subagent is run by its provider and cannot take messages. Message the parent thread instead.";

/// `PROVIDER_SEND_TURN_MAX_INPUT_CHARS`, which turn start checks the prompt against.
pub const MAX_INPUT_CHARS: usize = 120_000;

/// Why a command's input is not applied: `None` for one the schema refuses, else what own mode
/// does not apply.
pub type Undecoded = Option<String>;

pub const ACTORS: &[&str] = &["user", "agent", "system"];
pub const SOURCES: &[&str] = &["web", "mobile", "mcp", "provider", "server"];
pub const RUNTIME_MODES: &[&str] = &[
    "approval-required",
    "auto-accept-edits",
    "auto",
    "full-access",
];
pub const INTERACTION_MODES: &[&str] = &["default", "plan"];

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

/// Puts `key` after the last of `after` the object has, or at its end: the schema's order for an
/// optional field.
pub fn insert_after(object: &mut Map<String, Value>, after: &[&str], key: &str, value: Value) {
    let at = after
        .iter()
        .rev()
        .find_map(|known| object.keys().position(|present| present == known))
        .map_or(object.len(), |at| at + 1);
    object.shift_insert(at, key.to_owned(), value);
}

/// A stored message with its `senderThreadId`, where `OrchestrationV2ConversationMessage` puts
/// it.
pub fn message_with_sender(message: &mut Map<String, Value>, sender: Option<&Value>) {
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
pub fn item_with_sender(item: &mut Map<String, Value>, sender: Option<&Value>) {
    if let Some(sender) = sender.filter(|sender| sender.is_string()) {
        insert_after(
            item,
            &["messageId", "scheduledTaskId"],
            "senderThreadId",
            sender.clone(),
        );
    }
}

/// `notificationTurnItem`: an automatic message's item shows its notice instead of its text.
pub fn notification_item(item: &mut Map<String, Value>, notification: &Map<String, Value>) {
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

/// `isProviderNativeSubagentThread`.
pub fn is_native_subagent(thread: &Thread) -> bool {
    thread
        .get("lineage")
        .is_some_and(|lineage| lineage["relationshipToParent"] == "subagent")
        && thread.text("creationSource") == Some("provider")
}

/// `orchestrationV2RunWorkStartedAt` of the run that started last, which a run that continues
/// its work counts from.
pub fn previous_work_started_at(runs: &[Map<String, Value>]) -> Option<Value> {
    let at = |run: &Map<String, Value>| {
        run.get("startedAt")
            .and_then(Value::as_str)
            .and_then(parse_millis)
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

/// `hasTitleSetBeforeFirstMessage`: a title other than the seed, chosen before the first
/// message, stays.
pub fn title_set_before_first_message(thread: &Thread, seed: &str) -> bool {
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

pub fn trimmed(object: &Map<String, Value>, key: &str) -> Option<String> {
    let text = js_trim(object.get(key)?.as_str()?);
    (!text.is_empty()).then(|| text.to_owned())
}

pub fn literal(
    object: &Map<String, Value>,
    key: &str,
    allowed: &[&str],
) -> Result<String, Undecoded> {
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

fn not_applied(what: impl Into<String>) -> Refusal {
    Refusal::NotApplied(what.into())
}

/// `dispatchThreadCreate`.
pub fn create(exists: bool, thread_id: &str, create: &Create, now: i64) -> Result<Plan, Refusal> {
    if exists {
        return Err(Refusal::Failed {
            name: "OrchestratorThreadAlreadyExistsError",
            message: format!("Thread {thread_id} already exists. Use a new thread id."),
        });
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
        return Err(not_applied("a thread Rust cannot write exactly"));
    };
    Ok(Plan {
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
    })
}

/// A `user_message` turn item as `model_switch_since` inspects it.
#[derive(Debug, Clone)]
pub struct ShownMessage {
    pub message_id: Option<String>,
    pub input_intent: Option<String>,
    pub status: String,
    pub text: Option<String>,
    pub attachment_count: i64,
}

/// A thread run as `model_switch_since` inspects it.
#[derive(Debug, Clone)]
pub struct RunSelection {
    pub ordinal: i64,
    pub status: String,
    pub model_selection: Option<Value>,
    pub user_message_id: Option<String>,
    pub has_context_handoff: bool,
    pub completed_at: Option<String>,
}

/// `modelSwitchSince`: the change of model a new run brings, measured from the latest run the
/// timeline shows through its message or its handoff row; `Null` (left out) when there is none.
pub fn model_switch_since(
    user_messages: &[ShownMessage],
    runs: &[RunSelection],
    to: &Value,
) -> Value {
    // `isShownUserMessageItem`: clients hide pending queued messages, fold async answers into
    // their question and show `/compact` as a compaction row.
    let shown: HashSet<&str> = user_messages
        .iter()
        .filter_map(|item| {
            let id = item.message_id.as_deref()?;
            let queued =
                item.input_intent.as_deref() == Some("queued_turn") && item.status == "pending";
            let compaction = item.attachment_count == 0
                && js_trim(item.text.as_deref().unwrap_or_default()).to_lowercase() == "/compact";
            (!queued && !id.starts_with("async-answer:") && !compaction).then_some(id)
        })
        .collect();
    // `runRanAfter`: the later end, a run still going last, then the higher ordinal.
    let previous = runs
        .iter()
        .filter(|run| {
            run.status != "rolled_back"
                && run.status != "queued"
                && (run.has_context_handoff
                    || run
                        .user_message_id
                        .as_deref()
                        .is_some_and(|id| shown.contains(id)))
        })
        .max_by_key(|run| {
            let end = run
                .completed_at
                .as_deref()
                .and_then(parse_millis)
                .unwrap_or(i64::MAX);
            (end, run.ordinal)
        });
    match previous.and_then(|run| run.model_selection.as_ref()) {
        Some(from) if !selections_equal(from, to) => json!({ "from": from, "to": to }),
        _ => Value::Null,
    }
}

/// What `usage_limit_continuation` reads from the store for the thread.
#[derive(Debug, Clone, Default)]
pub struct UsageLimitFacts {
    pub latest_failed_run_id: Option<String>,
    pub latest_failed_run_provider_instance_id: Option<String>,
    pub failure_class: Option<String>,
    pub failure_reset_at: Option<String>,
    pub shell_last_error_class: Option<String>,
    pub has_pending_request: bool,
}

/// Checks `usageLimitContinuationOfRunId` and `usageLimitRecoveryRequestId`.
///
/// Returns `Some(outcome)` when the request is stale or blocked (in which case upstream emits a
/// no-op or requestId-bumping `thread.metadata-updated` and exits without starting a run), or
/// `None` when the continuation is current and may start.
pub fn usage_limit_continuation(
    thread_id: &str,
    command_id: &str,
    thread: &mut Thread,
    source: &str,
    request_id: Option<&str>,
    facts: &UsageLimitFacts,
    now: i64,
) -> Option<Result<Plan, Refusal>> {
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
    let recovery_reset_ms = recovery_reset_at.and_then(parse_millis);
    let snoozed = thread
        .millis("snoozedUntil")
        .is_some_and(|until| until > now);
    let stale = facts.latest_failed_run_id.as_deref() != Some(source)
        || facts.failure_class.as_deref() != Some("usage_limit")
        || facts.shell_last_error_class.as_deref() != Some("usage_limit")
        || !recovery_auto_resume
        || recovery_request_id != request_id
        || recovery_run_id != Some(source)
        || recovery_reset_at != facts.failure_reset_at.as_deref()
        || recovery_reset_ms.is_none_or(|ms| ms > now)
        || thread.archived()
        || thread.deleted()
        || thread.settled_override() == Some("settled")
        || thread.provider_instance_id() != facts.latest_failed_run_provider_instance_id.as_deref()
        || facts.has_pending_request
        || snoozed;
    if !stale {
        return None;
    }
    if recovery_auto_resume
        && recovery_request_id == request_id
        && recovery_run_id == Some(source)
        && snoozed
        && let Some(rec) = &recovery
    {
        let bumped = match limit_recovery_with(rec, &[("requestId", json!(command_id))]) {
            Ok(bumped) => bumped,
            Err(refusal) => return Some(Err(refusal)),
        };
        thread.set("limitRecovery", bumped);
    }
    let Ok(payload) = thread.encode() else {
        return Some(Err(not_applied(
            "a thread whose stored payload Rust cannot write back exactly",
        )));
    };
    Some(Ok(Plan {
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
    }))
}

/// How a message with a delivery intent joins the thread's active run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Steer {
    /// It queues behind the run.
    Queue,
    /// It queues, parked until the run's turn runs (`steerWhenReadyRunId`).
    Park,
    /// It steers the run's turn, into it as it runs or by restarting it with itself as the
    /// input.
    Restart {
        selection_changed: bool,
        policy: Policy,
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

/// The parts of a message `steer_mode` decides from.
#[derive(Debug, Clone, Copy)]
pub struct SteerMessage<'a> {
    pub text: &'a str,
    pub attachments: &'a [Value],
    pub created_by: &'a str,
    pub limit: Option<&'a Limit>,
    pub steer: Option<&'a SteerProviderFacts>,
}

/// What `steer_mode` reads of the active run and its session from the store.
#[derive(Debug, Clone)]
pub struct SteerFacts {
    pub turn_running: bool,
    pub session_turns: Value,
    pub target_message: Option<Map<String, Value>>,
    pub latest_turn_status: Option<String>,
    pub stopped: bool,
    pub own_message_queued: bool,
    pub has_session: bool,
    pub turn_started_modes: (String, String),
}

/// `resolveDeliveryIntent`, `resolveMessageDispatchIntent`, and the steer branches of
/// `dispatchMessage` and `dispatchSteerIntoRun`, for a user's message to the active `run`.
///
/// `intent` is the message's delivery intent, or `queue` for a report an agent queued from
/// another thread (`queued_report`): tern's own rule, not upstream's. Such a report reaches a turn
/// that runs and takes a steer without stopping, as the turn may be the one waiting for it; it
/// queues anywhere else, as asked.
pub fn steer_mode(
    thread_id: &str,
    message: &SteerMessage<'_>,
    intent: &str,
    run: &Map<String, Value>,
    model_selection: &Value,
    facts: &SteerFacts,
) -> Result<Steer, Refusal> {
    let text = |key: &str| run.get(key).and_then(Value::as_str).unwrap_or_default();
    let (run_id, status) = (text("id"), text("status"));
    let turn_running = facts.turn_running;
    let session_turns = &facts.session_turns;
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
    let target_refusal = facts.target_message.as_ref().and_then(|stored| {
        commands::target_refusal(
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
                && waits_for_turn(session_turns)))
    {
        mode = Mode::Queue;
    }
    // A provider runs a steered command in place of the turn's task, so commands wait.
    if mode == Mode::Steer && commands::is_slash_command(message.text, message.attachments) {
        mode = Mode::Queue;
    }
    // Files the running turn cannot take as it runs would restart it, which a report must not.
    if intent == "queue"
        && mode == Mode::Steer
        && attachments_need_restart(session_turns, message.attachments)
    {
        mode = Mode::Queue;
    }
    // A turn that already ended takes the message as a new turn.
    if mode != Mode::Queue
        && matches!(status, "running" | "waiting")
        && facts.latest_turn_status.as_deref().is_some_and(|turn| {
            turn == "completed" || (mode == Mode::Restart && turn != "pending" && turn != "running")
        })
    {
        mode = Mode::Queue;
    }
    // Stop leaves the run running until its provider stops: a plain send queues behind it, and
    // so does an explicit restart, which has only its start left.
    let stopped = facts.stopped;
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
        && facts.own_message_queued
    {
        mode = Mode::Queue;
    }
    let maintenance = commands::is_maintenance(message.text, message.attachments);
    if mode == Mode::Restart
        && !maintenance
        && target_refusal.is_none()
        && status == "running"
        && session_turns["supportsInterrupt"] == true
        && session_turns["supportsQueuedMessages"] == true
        && session_turns["supportsSteeringByInterruptRestart"] != true
    {
        return Err(not_applied(
            "a restart that stops the provider's turn and runs the message next",
        ));
    }
    let parks = mode == Mode::Steer
        && (matches!(status, "preparing" | "starting") || (status == "running" && !turn_running))
        && !stopped;
    // A parked steer is delivered later, without the caller's limit, so only a caller allowed
    // any turn may park one; such a caller's message waits for its own turn instead.
    if parks && message.limit.is_some_and(Limit::forbids_parked_steer) {
        return Ok(Steer::Queue);
    }
    if parks {
        let Some(steer_facts) = message.steer.filter(|facts| facts.run_id == run_id) else {
            return Err(not_applied(
                "a steer whose run changed while it was decided",
            ));
        };
        let adapter_turns = match &steer_facts.adapter_turns {
            Ok(turns) => turns,
            Err(error) => return Err(Refusal::Dispatch(error.clone())),
        };
        steering_execution(adapter_turns, false)?;
        if let Some(cause) = commands::steering_refusal(message.text, message.attachments) {
            return Err(Refusal::Dispatch(cause.to_owned()));
        }
        return Ok(Steer::Park);
    }
    if mode == Mode::Queue {
        return Ok(Steer::Queue);
    }
    let dispatch = |cause: String| Err(Refusal::Dispatch(cause));
    // `ensureSteeringMessage`, then the target's own command.
    if let Some(cause) = commands::steering_refusal(message.text, message.attachments) {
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
    if !facts.has_session {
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
    let selection_changed = selection_change(message.steer, run, model_selection)?;
    let force_restart =
        mode == Mode::Restart || attachments_need_restart(session_turns, message.attachments);
    let policy = steering_execution(session_turns, force_restart)?;
    // A steer into the running turn runs in the modes the turn started with.
    if policy == Policy::Active
        && let Some(limit) = message.limit
    {
        let (runtime_mode, interaction_mode) = &facts.turn_started_modes;
        if let Some(refusal) = limit.refusal(thread_id, runtime_mode, interaction_mode) {
            return Err(refusal);
        }
    }
    Ok(Steer::Restart {
        selection_changed,
        policy,
    })
}
