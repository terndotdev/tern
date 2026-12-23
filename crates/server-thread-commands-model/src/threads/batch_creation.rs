//! What creating one of an agent's threads decides (tern's `create_threads`), from what
//! `tern-server-threads`' `threads::batch_creation` reads in the creation's transaction: the ids
//! of an entry's thread, message and commands, the same on every retry (`BatchEntry`), the run
//! that must own the request (`owning_run`), whether an earlier attempt's receipt is this
//! entry's (`own_receipt`), whether the calling thread is still the one the entry was resolved
//! from (`resolved_from`), whether the thread's modes and provider are allowed (`check_modes`,
//! `check_provider`), the thread to create (`create`), the record of it on the caller's timeline
//! (`creation_record`) and the tool's answer (`answer`).

use serde_json::{Map, Value, json};
use tern_server_projection_model::thread::Thread;
use tern_server_wire::uri::encode_uri_component;

use super::control;
use super::metadata::{UpdateError, mode_code};
use super::plan::{Event, Refusal};
use crate::turns::intake::{Create, Limit};

type Record = Map<String, Value>;

/// One thread an agent asked for.
#[derive(Debug, Clone, PartialEq)]
pub struct BatchEntry {
    pub namespace: String,
    pub request_key: String,
    pub index: usize,
    /// The calling thread's shell the entry was resolved from.
    pub caller: Value,
    pub caller_provider: String,
    pub title: String,
    pub explicit_title: bool,
    pub prompt: Option<String>,
    /// `None` when the thread was there already as the request was resolved.
    pub selection: Option<BatchSelection>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BatchSelection {
    pub model: Value,
    pub runtime_mode: String,
    pub interaction_mode: String,
}

impl BatchEntry {
    fn id(&self, kind: &str) -> String {
        format!(
            "{kind}:mcp:{}:{}:{}",
            encode_uri_component(&self.namespace),
            encode_uri_component(&self.request_key),
            self.index
        )
    }

    /// The id of the entry's command `name`.
    pub fn command(&self, name: &str) -> String {
        format!(
            "command:mcp:{}:{name}:{}:{}",
            encode_uri_component(&self.namespace),
            encode_uri_component(&self.request_key),
            self.index
        )
    }

    pub fn thread_id(&self) -> String {
        self.id("thread")
    }

    /// The first message as `message.dispatch` input, sent by the thread `parent_id`.
    pub fn message_input(&self, parent_id: &str) -> Option<Record> {
        let text = self.prompt.as_ref()?;
        let mut input = Record::new();
        input.insert("messageId".into(), json!(self.id("message")));
        input.insert("text".into(), json!(text));
        input.insert("attachments".into(), json!([]));
        input.insert("senderThreadId".into(), json!(parent_id));
        input.insert("createdBy".into(), json!("agent"));
        input.insert("creationSource".into(), json!("mcp"));
        input.insert("dispatchMode".into(), json!({"type": "start_immediately"}));
        Some(input)
    }
}

/// What a refused command answers.
pub fn refused(refusal: Refusal) -> UpdateError {
    match refusal {
        Refusal::Failed { message, .. }
        | Refusal::Caused { message, .. }
        | Refusal::Dispatch(message) => UpdateError::new("orchestration_error", message),
        Refusal::NotApplied(what) => UpdateError::new(
            "orchestration_error",
            format!("tern-server does not apply {what} yet."),
        ),
        Refusal::Missing => UpdateError::new("thread_not_found", "The thread was not found."),
    }
}

/// The refusal of an entry whose command id another command took.
pub fn id_in_use() -> UpdateError {
    UpdateError::new(
        "orchestration_error",
        "The creation request ID is already in use.",
    )
}

fn value(thread: &Thread, field: &str) -> Value {
    thread.get(field).cloned().unwrap_or_default()
}

/// The calling thread's modes, which the threads it creates may not exceed.
pub fn caller_limit(parent: &Thread) -> Limit {
    Limit {
        runtime_mode: parent.text("runtimeMode").unwrap_or_default().to_owned(),
        interaction_mode: parent
            .text("interactionMode")
            .unwrap_or_default()
            .to_owned(),
    }
}

/// The calling thread's active run, which must be the one the entry was asked from, on the
/// provider that asked, in a thread that is not archived.
pub fn owning_run<'a>(
    parent: &Thread,
    runs: &'a [Record],
    entry: &BatchEntry,
) -> Result<&'a Record, UpdateError> {
    runs.iter()
        .rev()
        .find(|run| control::is_active(run))
        .filter(|run| {
            !parent.archived()
                && run.get("id") == entry.caller.get("activeRunId")
                && run.get("providerInstanceId").and_then(Value::as_str)
                    == Some(entry.caller_provider.as_str())
                && run.get("rootNodeId").is_some_and(Value::is_string)
        })
        .ok_or_else(|| {
            UpdateError::new(
                "parent_not_active",
                "Thread creation requires an active run owned by this MCP provider session.",
            )
        })
}

/// Whether the receipt of the entry's creation is one it left: its thread was created then, and
/// a retry continues from there.
pub fn own_receipt(
    status: &str,
    command_type: &str,
    receipt_thread_id: &str,
    thread_id: &str,
) -> Result<(), UpdateError> {
    if status == "accepted" && command_type == "thread.create" && receipt_thread_id == thread_id {
        return Ok(());
    }
    Err(id_in_use())
}

/// The model and modes of a new thread, while the calling thread is as it was when they were
/// resolved from it. An entry without them found its thread there already, though no receipt says
/// the entry created it.
pub fn resolved_from<'a>(
    parent: &Thread,
    entry: &'a BatchEntry,
) -> Result<&'a BatchSelection, UpdateError> {
    // Target resolution used this snapshot, including the modes that govern its options.
    if [
        "modelSelection",
        "runtimeMode",
        "interactionMode",
        "projectId",
        "branch",
        "worktreePath",
    ]
    .iter()
    .any(|field| value(parent, field) != entry.caller[*field])
    {
        return Err(UpdateError::new(
            "invalid_request",
            "The calling thread changed. Retry the creation request.",
        ));
    }
    entry
        .selection
        .as_ref()
        .ok_or_else(|| UpdateError::new("orchestration_error", "The thread ID is already in use."))
}

/// Whether the calling thread's project was `found`.
pub fn check_project(found: bool) -> Result<(), UpdateError> {
    if found {
        return Ok(());
    }
    Err(UpdateError::new(
        "invalid_request",
        "The calling thread's project was not found.",
    ))
}

/// Whether a thread in these modes stays within its caller's.
pub fn check_modes(limit: &Limit, runtime: &str, interaction: &str) -> Result<(), UpdateError> {
    match limit.exceeded(runtime, interaction) {
        None => Ok(()),
        Some(mode) => Err(UpdateError::new(
            mode_code(mode),
            format!("Thread modes {runtime}/{interaction} exceed the calling thread's modes."),
        )),
    }
}

/// Whether the provider `instance` is `enabled` for the project.
pub fn check_provider(enabled: bool, project: &str, instance: &str) -> Result<(), UpdateError> {
    if enabled {
        return Ok(());
    }
    Err(UpdateError::new(
        "invalid_request",
        format!("Provider instance \"{instance}\" is disabled for project {project}."),
    ))
}

/// The thread the entry creates, in its caller's project, checkout and tools.
pub fn create(entry: &BatchEntry, selection: &BatchSelection, parent: &Thread) -> Create {
    Create {
        project_id: parent.text("projectId").unwrap_or_default().to_owned(),
        title: entry.title.clone(),
        title_renamed: entry.explicit_title.then_some(true),
        model_selection: selection.model.clone(),
        runtime_mode: selection.runtime_mode.clone(),
        interaction_mode: selection.interaction_mode.clone(),
        branch: value(parent, "branch"),
        worktree_path: value(parent, "worktreePath"),
        created_by: "agent".into(),
        creation_source: "mcp".into(),
        tool_overrides: parent.get("toolOverrides").cloned(),
        link_origin: parent.get("linkOrigin").cloned(),
        workflow_run: None,
    }
}

/// The item `item_id` on the timeline of `parent`, in the `run` that asked, that names the
/// thread created and its first run. `provider_turn` is the run's provider turn.
pub fn creation_record(
    item_id: &str,
    run: &Record,
    provider_turn: Option<&Record>,
    parent: &str,
    target: &Thread,
    target_run: Option<&Record>,
    at: &str,
) -> Event {
    let at_run = |key: &str| run.get(key).cloned().unwrap_or_default();
    let model = value(target, "modelSelection");
    let fields = [
        ("id", json!(item_id)),
        ("threadId", json!(parent)),
        ("runId", at_run("id")),
        ("nodeId", at_run("rootNodeId")),
        ("providerThreadId", at_run("providerThreadId")),
        (
            "providerTurnId",
            json!(provider_turn.and_then(|turn| turn.get("id"))),
        ),
        ("nativeItemRef", Value::Null),
        ("parentItemId", Value::Null),
        ("ordinal", json!(0)),
        ("status", json!("completed")),
        ("title", value(target, "title")),
        ("startedAt", json!(at)),
        ("completedAt", json!(at)),
        ("updatedAt", json!(at)),
        ("type", json!("thread_created")),
        ("targetThreadId", json!(target.id())),
        (
            "targetRunId",
            json!(target_run.and_then(|run| run.get("id"))),
        ),
        ("targetProviderInstanceId", model["instanceId"].clone()),
        ("targetModel", model["model"].clone()),
    ];
    let text = |key: &str| run.get(key).and_then(Value::as_str).map(str::to_owned);
    Event {
        kind: "turn-item.updated",
        thread_id: parent.to_owned(),
        run_id: text("id"),
        node_id: text("rootNodeId"),
        provider_instance_id: text("providerInstanceId"),
        occurred_at: at.to_owned(),
        payload: fields
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value))
            .collect(),
        ..Event::default()
    }
}

/// What the tool says of the created thread and its first run.
pub fn answer(thread_id: &str, thread: &Thread, run: Option<&Record>) -> Value {
    let model = value(thread, "modelSelection");
    json!({
        "threadId": thread_id, "title": value(thread, "title"),
        "runId": run.and_then(|run| run.get("id")),
        "status": run.and_then(|run| run.get("status")).and_then(Value::as_str).unwrap_or("idle"),
        "createdBy": value(thread, "createdBy"), "creationSource": value(thread, "creationSource"),
        "providerInstanceId": model["instanceId"], "model": model["model"],
    })
}
