//! What `orchestration.launchThread` decides of what it read, ported from `ws.ts` (the error
//! answer), `ThreadLaunchService` (`launch`, `validateReusableThread`) and `Orchestrator.ts`
//! (`threadCreateInitialMessage`, `dispatchPreparedRunRelease`, the `expectedEmpty` check of
//! `thread.metadata.update`).
//!
//! `tern-server-threads`' `threads::launch` reads the project, the receipts, the thread and the
//! run a launch left, and hands them in here: which thread the launch takes (`target`,
//! `receipt_thread`), whether a reused thread may change workspace (`reusable`) and its claim
//! (`claim_empty`), how a refused internal command is recorded (`rejection`), which receipts
//! refuse a launch again (`previously_rejected`), whether an agent's first message stays within
//! its modes (`mode_limit_failure`), what the launch prepares (`Launched`), the branch a root
//! launch starts on (`checked_out_branch`), the release of its prepared run (`release`), what a
//! receipt the launch already has gives (`recorded_thread`, `replayed`), and the answers of a
//! launch (`launched_answer`) and of a failed step (`launch_error`).

use serde_json::{Map, Value, json};
use tern_server_projection_model::thread::{Thread, Unreadable};
use tern_server_wire::time::iso;

use super::dispatch::Receipt;
use super::plan::{Effect, Event, Plan, Refusal};
use crate::turns::intake::Limit;
use crate::turns::schemas::ordered;

/// A failed step, as `ThreadLaunchError` names it.
#[derive(Debug, Clone, PartialEq)]
pub struct Failure {
    pub operation: &'static str,
    pub cause: Value,
}

impl Failure {
    pub fn new(operation: &'static str, cause: impl Into<Value>) -> Self {
        Self {
            operation,
            cause: cause.into(),
        }
    }

    /// A step own mode does not apply yet.
    pub fn not_applied(operation: &'static str, what: &str) -> Self {
        Self::new(operation, format!("tern-server does not apply {what} yet."))
    }

    /// Why the step failed, as the log names it: the cause's text or message, else the cause.
    pub fn reason(&self) -> String {
        match &self.cause {
            Value::String(reason) => reason.clone(),
            cause => match cause.get("message").and_then(Value::as_str) {
                Some(message) => message.to_owned(),
                None => cause.to_string(),
            },
        }
    }
}

/// `OrchestrationV2ThreadLaunchError` for a failed step of the launch `command_id`.
pub fn launch_error(command_id: &str, project_id: &str, failure: Failure) -> Value {
    let mut cause = json!({
        "name": "ThreadLaunchError",
        "message": format!(
            "Thread launch {command_id} failed during {}.",
            failure.operation
        ),
    });
    cause["cause"] = failure.cause;
    json!({
        "_tag": "OrchestrationV2ThreadLaunchError",
        "commandId": command_id,
        "projectId": project_id,
        "message": "Failed to launch thread",
        "cause": cause,
    })
}

/// `OrchestrationV2ThreadLaunchError` around an error that is not a step's (claiming uploads),
/// which carries that error's message.
pub fn launch_refusal(command_id: &str, project_id: &str, error: Value) -> Value {
    json!({
        "_tag": "OrchestrationV2ThreadLaunchError",
        "commandId": command_id,
        "projectId": project_id,
        "message": error["message"],
        "cause": error,
    })
}

/// Whether the launch may go on to its thread: its project exists, and a launch that reuses a
/// thread names it.
pub fn target(project_found: bool, reuse: bool, thread_id: &str) -> Result<(), Failure> {
    if !project_found {
        return Err(Failure::new("resolve-project", "Project not found."));
    }
    if reuse && thread_id.is_empty() {
        return Err(Failure::new(
            "update-thread",
            "Reusing an existing thread requires a thread id.",
        ));
    }
    Ok(())
}

/// Whether a launch that names no thread may take the one its accepted receipt recorded: only
/// while that thread is readable and still in the launch's project.
pub fn receipt_thread(thread: Option<&Thread>, project_id: &str) -> Result<(), Failure> {
    let Some(thread) = thread else {
        return Err(Failure::new("create-thread", "Thread not found."));
    };
    if thread.text("projectId") != Some(project_id) {
        return Err(Failure::new("resolve-project", "Project identity changed."));
    }
    Ok(())
}

/// Whether the launch's thread, once claimed, is still the launch project's.
pub fn claimed_thread(thread: Option<&Thread>, project_id: &str) -> Result<(), Failure> {
    if thread.is_some_and(|thread| thread.text("projectId") == Some(project_id)) {
        Ok(())
    } else {
        Err(Failure::new("resolve-project", "Project identity changed."))
    }
}

/// The answer for uploads a launch could not claim, as it names no thread to claim them for.
pub fn uploads_refusal(
    command_id: &str,
    project_id: &str,
    thread_id: &str,
    pending_uploads: bool,
) -> Option<Value> {
    (pending_uploads && thread_id.is_empty()).then(|| {
        launch_refusal(
            command_id,
            project_id,
            json!({
                "name": "AttachmentClaimError",
                "message": "Uploaded attachments need a thread id at launch.",
            }),
        )
    })
}

/// The thread a launch that names none already made: the one its receipt recorded, as a retry has
/// no client id, and a new id would collide with the receipt.
pub fn recorded_thread(receipt: Option<Receipt>) -> Option<String> {
    receipt
        .filter(|receipt| receipt.accepted() && receipt.command_type == "thread.create")
        .map(|receipt| receipt.thread_id)
}

/// The step a launch's claim on its thread is.
pub fn claim_step(reuse: bool) -> &'static str {
    if reuse {
        "update-thread"
    } else {
        "create-thread"
    }
}

/// The sequence the receipt of the launch's command `command_id` recorded, or the launch refused
/// again during `operation`.
pub fn replayed(
    operation: &'static str,
    command_id: &str,
    receipt: Receipt,
) -> Result<i64, Failure> {
    if receipt.accepted() {
        Ok(receipt.result_sequence)
    } else {
        Err(previously_rejected(operation, command_id, receipt.error))
    }
}

/// The command of a first message the launch's claim did not carry.
pub fn initial_message_command(command_id: &str) -> String {
    format!("{command_id}:initial-message")
}

/// A command whose receipt refused it before refuses the launch again, during `operation`.
pub fn previously_rejected(
    operation: &'static str,
    command_id: &str,
    error: Option<String>,
) -> Failure {
    Failure::new(
        operation,
        json!({
            "name": "OrchestratorCommandPreviouslyRejectedError",
            "message": format!(
                "Command {command_id} was previously rejected: {}",
                error.unwrap_or_else(|| "Previously rejected.".to_owned())
            ),
        }),
    )
}

/// A new launch into the No project's own folder, which would share the folder of all its
/// threads, is not applied: it works in a folder of its own (`scratch_folder`).
pub fn scratch_root_refusal(scratch_root: bool, root_strategy: bool) -> Option<Failure> {
    (scratch_root && root_strategy)
        .then(|| Failure::not_applied("create-thread", "a launch into the No project's own folder"))
}

/// `validateReusableThread`: only an empty active thread of the launch's project can change
/// workspace during a launch. `used` is whether the thread has a message or a run.
pub fn reusable(
    thread: Option<&Thread>,
    thread_id: &str,
    project_id: &str,
    used: bool,
) -> Result<(), Failure> {
    let Some(thread) = thread else {
        return Err(Failure::new(
            "update-thread",
            json!({
                "name": "ProjectionStoreThreadNotFoundError",
                "message": format!("Thread {thread_id} was not found."),
            }),
        ));
    };
    if thread.text("projectId") != Some(project_id) || thread.archived() || thread.deleted() || used
    {
        return Err(Failure::new(
            "update-thread",
            "Only an empty active thread in the target project can change workspace during launch.",
        ));
    }
    Ok(())
}

/// `thread.metadata.update` with `expectedEmpty`: a launch claims a thread it reuses, which must
/// be there, not deleted and still empty (`used` is whether it has a message or a run).
pub fn claim_empty(
    thread: Option<Result<Thread, Unreadable>>,
    thread_id: &str,
    used: bool,
    now: i64,
) -> Result<Plan, Refusal> {
    let mut thread = match thread {
        None => return Err(Refusal::Missing),
        Some(Err(_)) => {
            return Err(Refusal::NotApplied(
                "a thread whose stored payload Rust cannot write back exactly".to_owned(),
            ));
        }
        Some(Ok(thread)) => thread,
    };
    if thread.deleted() {
        return Err(Refusal::Dispatch(format!("Thread {thread_id} is deleted.")));
    }
    if used {
        return Err(Refusal::Dispatch(format!(
            "Thread {thread_id} is no longer empty."
        )));
    }
    let now = iso(now);
    thread.set("updatedAt", json!(now));
    let Ok(payload) = thread.encode() else {
        return Err(Refusal::NotApplied(
            "a thread Rust cannot write exactly".to_owned(),
        ));
    };
    Ok(Plan {
        events: vec![Event {
            kind: "thread.metadata-updated",
            thread_id: thread_id.to_owned(),
            provider_instance_id: thread.provider_instance_id().map(str::to_owned),
            occurred_at: now,
            thread: Some(payload.clone()),
            payload,
            ..Event::default()
        }],
        ..Plan::default()
    })
}

/// What a refused internal command leaves: `Ok` with the message its rejected receipt records,
/// or `Err` with what own mode does not apply, which writes nothing.
pub fn rejection(thread_id: &str, refusal: Refusal) -> Result<String, String> {
    match refusal {
        Refusal::NotApplied(what) => Err(what),
        Refusal::Missing => Ok(format!(
            "No orchestration projection exists for thread {thread_id}."
        )),
        Refusal::Dispatch(cause) => Ok(cause),
        Refusal::Failed { message, .. } | Refusal::Caused { message, .. } => Ok(message),
    }
}

/// An agent's launch can land on a thread a concurrent launch made with broader modes: its first
/// message is refused when the thread runs above the launch's own modes.
pub fn mode_limit_failure(limit: &Limit, thread_id: &str, thread: &Thread) -> Option<Failure> {
    let refusal = limit.refusal(
        thread_id,
        thread.text("runtimeMode").unwrap_or_default(),
        thread.text("interactionMode").unwrap_or_default(),
    )?;
    let message = match refusal {
        Refusal::Caused { message, .. } | Refusal::Failed { message, .. } => message,
        Refusal::Dispatch(message) | Refusal::NotApplied(message) => message,
        Refusal::Missing => String::new(),
    };
    Some(Failure::new(
        "dispatch-message",
        json!({ "name": "OrchestratorThreadAboveModeLimitError", "message": message }),
    ))
}

/// What the launch's commit left.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Launched {
    pub sequence: i64,
    /// The receipt existed already.
    pub replayed: bool,
    /// The first message's run, when it still waits on its workspace.
    pub preparing_run: Option<String>,
    /// Whether the launch is prepared: its run is waiting, or it is a first launch without a
    /// message, whose workspace is still recorded.
    pub prepare: bool,
}

impl Launched {
    /// A launch without a first message: prepared unless its claim was replayed.
    pub fn without_message(sequence: i64, replayed: bool) -> Self {
        Self {
            sequence,
            replayed,
            preparing_run: None,
            prepare: !replayed,
        }
    }

    /// A launch whose first message made `run`: prepared while the run still waits.
    pub fn with_run(sequence: i64, replayed: bool, (run, preparing): (String, bool)) -> Self {
        Self {
            sequence,
            replayed,
            preparing_run: preparing.then_some(run),
            prepare: preparing,
        }
    }
}

/// What `orchestration.launchThread` answers. `sequence` is its first message's: a launch without
/// one has none to wait for.
pub fn launched_answer(
    thread_id: &str,
    projection: Value,
    resumed: bool,
    sequence: Option<i64>,
) -> Value {
    let mut answer = Map::new();
    answer.insert("threadId".into(), json!(thread_id));
    answer.insert("projection".into(), projection);
    answer.insert("resumed".into(), json!(resumed));
    if let Some(sequence) = sequence {
        answer.insert("sequence".into(), json!(sequence));
    }
    Value::Object(answer)
}

/// A first message accepted without the run it makes.
pub fn runless_message() -> Failure {
    Failure::new(
        "dispatch-message",
        "Initial message was accepted without a durable run.",
    )
}

/// `launchBranch` for a root launch from what `git symbolic-ref --quiet HEAD` printed: the branch
/// checked out, or none on an empty answer.
pub fn checked_out_branch(printed: &str) -> Option<String> {
    let printed = printed.trim_matches(|c: char| c.is_ascii_whitespace());
    let branch = printed.strip_prefix("refs/heads/").unwrap_or(printed);
    (!branch.is_empty()).then(|| branch.to_owned())
}

/// Why a run is not released or prepared further.
pub fn not_waiting(run_id: &str) -> Refusal {
    Refusal::Dispatch(format!(
        "Run {run_id} is not awaiting workspace preparation."
    ))
}

/// What `dispatchPreparedRunRelease` read: the run and, by its ids, its root node, whether its
/// provider thread and active attempt exist, its preparation item, its thread, and where the
/// thread's turns run (`None` when the project is gone).
pub struct ReleaseReads {
    pub run: Option<Map<String, Value>>,
    pub node: Option<Map<String, Value>>,
    pub provider_thread: bool,
    pub item: Option<Map<String, Value>>,
    pub attempt: bool,
    pub thread: Option<Result<Thread, Unreadable>>,
    pub cwd: Option<String>,
}

/// A record's text field, or empty.
pub fn text(record: &Map<String, Value>, key: &str) -> String {
    record
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

/// `dispatchPreparedRunRelease`: the run's checkpoint scope (`scope_id`), its preparation item
/// completed, the run starting, and the effect that starts its turn. Only a preparing run with
/// all its records is released, on a thread that can be written back and whose project is there.
pub fn release(
    command_id: &str,
    thread_id: &str,
    run_id: &str,
    scope_id: &str,
    reads: ReleaseReads,
    now: i64,
) -> Result<Plan, Refusal> {
    let ReleaseReads {
        run,
        node,
        provider_thread,
        item,
        attempt,
        thread,
        cwd,
    } = reads;
    let (Some(run), Some(mut node), true, Some(mut item), true) =
        (run, node, provider_thread, item, attempt)
    else {
        return Err(not_waiting(run_id));
    };
    if run.get("status").and_then(Value::as_str) != Some("preparing") {
        return Err(not_waiting(run_id));
    }
    match thread {
        Some(Ok(_)) => {}
        None => return Err(Refusal::Missing),
        Some(Err(_)) => {
            return Err(Refusal::NotApplied(
                "a thread whose stored payload Rust cannot write back exactly".to_owned(),
            ));
        }
    }
    let Some(cwd) = cwd else {
        return Err(Refusal::Dispatch(
            "The thread's project is gone.".to_owned(),
        ));
    };
    let now = iso(now);
    let instance = run
        .get("providerInstanceId")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let node_id = text(&node, "id");
    let scoped = |kind: &'static str, payload: Map<String, Value>| Event {
        kind,
        thread_id: thread_id.to_owned(),
        run_id: Some(run_id.to_owned()),
        node_id: Some(node_id.clone()),
        provider_instance_id: instance.clone(),
        occurred_at: now.clone(),
        payload,
        ..Event::default()
    };
    let scope = ordered(&[
        ("id", json!(scope_id)),
        ("threadId", json!(thread_id)),
        ("runId", json!(run_id)),
        ("nodeId", json!(node_id)),
        ("parentScopeId", Value::Null),
        ("providerThreadId", json!(text(&run, "providerThreadId"))),
        ("kind", json!("root_run")),
        ("ordinalWithinParent", json!(0)),
        ("advancesAppRunCount", json!(true)),
        ("cwd", json!(cwd)),
        ("createdAt", json!(now)),
    ]);
    node.insert("checkpointScopeId".into(), json!(scope_id));
    item.insert("status".into(), json!("completed"));
    item.insert("title".into(), json!("Workspace ready"));
    item.insert("output".into(), json!("Workspace preparation completed."));
    item.insert("exitCode".into(), json!(0));
    item.insert("completedAt".into(), json!(now));
    item.insert("updatedAt".into(), json!(now));
    let mut started = run.clone();
    started.insert("status".into(), json!("starting"));
    Ok(Plan {
        events: vec![
            scoped("checkpoint-scope.created", scope),
            scoped("node.updated", node),
            scoped("turn-item.updated", item),
            scoped("run.updated", started),
        ],
        effects: vec![Effect {
            id: format!("effect:{command_id}:provider-turn.start:{run_id}"),
            request: json!({ "type": "provider-turn.start", "runId": run_id }),
        }],
        ..Plan::default()
    })
}
