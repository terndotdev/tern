//! What dispatching a thread command decides around the command itself, ported from `ws.ts` (what a
//! client's command says of itself and the error answer), `Orchestrator.ts`
//! (`dispatchWithReceiptEffect`, `replayCommandReceipt`, `deleteChildThreads`) and
//! `ThreadMessageIntake` (what becomes of claimed uploads): the answer a receipt already recorded
//! gives (`replay`), the error a refusal becomes and whether a rejected receipt records it
//! (`refused`), how a client is told of it (`dispatch_error`), what a command reads before it is
//! decided and starts after it commits, and what a project's delete makes of its threads'
//! refusals.
//!
//! What reads or writes stays in `tern-server-threads`' `threads`: the receipts, the transaction,
//! the uploads' files, the provider's answers, the queue and the effects.

use serde_json::{Map, Value, json};
use tern_server_projection_model::thread::Thread;
use tern_server_wire::schema::js_trim;

use super::plan::Refusal;
use super::respond::declined;
use crate::turns::intake::Limit;

/// The generic message upstream's answer falls back to.
const GENERIC_MESSAGE: &str = "Failed to dispatch orchestration V2 command";

/// The messages that say only that a command failed, by how they start.
const USER_FACING_SKIPPED: &[&str] = &[
    GENERIC_MESSAGE,
    "Failed to dispatch orchestration command ",
    "Provider adapter failed while dispatching orchestration command ",
];

/// A command as its receipt names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Named<'a> {
    pub command_id: &'a str,
    /// Its `type`.
    pub command_type: &'a str,
    pub thread_id: &'a str,
}

/// An error upstream's RPC encodes as a `Schema.Defect`: its name, message and cause.
#[derive(Debug, Clone, PartialEq)]
pub struct Cause {
    pub name: &'static str,
    pub message: String,
    pub cause: Option<Value>,
}

impl Cause {
    pub fn to_json(&self) -> Value {
        let mut value = json!({ "name": self.name, "message": self.message });
        if let Some(cause) = &self.cause {
            value["cause"] = cause.clone();
        }
        value
    }

    /// `OrchestratorDispatchError`.
    pub fn dispatch(command_id: &str, command_type: &str, cause: Option<Value>) -> Self {
        Self {
            name: "OrchestratorDispatchError",
            message: format!(
                "Failed to dispatch orchestration command {command_type} ({command_id})."
            ),
            cause,
        }
    }

    /// `OrchestratorProjectionError` for a thread that is not there.
    pub fn missing(thread_id: &str) -> Self {
        Self {
            name: "OrchestratorProjectionError",
            message: format!("Failed to load orchestration projection for thread {thread_id}."),
            cause: Some(json!({
                "name": "ProjectionStoreThreadNotFoundError",
                "message": format!("No orchestration projection exists for thread {thread_id}."),
            })),
        }
    }
}

/// `collectErrorMessages` over an encoded error.
fn collect_messages(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::String(text) => {
            let text = js_trim(text);
            if !text.is_empty() {
                out.push(text.to_owned());
            }
        }
        Value::Object(object) => {
            if let Some(message) = object
                .get("message")
                .and_then(Value::as_str)
                .map(js_trim)
                .filter(|message| !message.is_empty())
            {
                out.push(message.to_owned());
            }
            if let Some(cause) = object.get("cause") {
                collect_messages(cause, out);
            }
        }
        _ => {}
    }
}

/// `userFacingDispatchErrorMessage`: the last message that is not a generic one. A message said
/// again counts where it was first said.
fn user_facing(cause: &Value) -> Option<String> {
    let mut messages = Vec::new();
    collect_messages(cause, &mut messages);
    let mut seen: Vec<&String> = Vec::new();
    for message in &messages {
        if !USER_FACING_SKIPPED
            .iter()
            .any(|prefix| message.starts_with(prefix))
            && !seen.contains(&message)
        {
            seen.push(message);
        }
    }
    seen.last().map(|message| (*message).clone())
}

/// `OrchestrationV2DispatchCommandError` as `ws.ts` answers it.
pub fn dispatch_error(command_id: &str, command_type: &str, cause: &Value) -> Value {
    let detail = user_facing(cause);
    let mut error = Map::new();
    error.insert("_tag".into(), json!("OrchestrationV2DispatchCommandError"));
    error.insert("commandId".into(), json!(command_id));
    error.insert("commandType".into(), json!(command_type));
    error.insert(
        "message".into(),
        json!(detail.clone().unwrap_or_else(|| GENERIC_MESSAGE.to_owned())),
    );
    if let Some(detail) = detail {
        error.insert("detail".into(), json!(detail));
    }
    error.insert("cause".into(), cause.clone());
    Value::Object(error)
}

/// The answer for a command that failed before it was decided, with why.
pub fn failed_error(command_id: &str, command_type: &str, why: String) -> Value {
    let cause = Cause::dispatch(command_id, command_type, Some(Value::String(why)));
    dispatch_error(command_id, command_type, &cause.to_json())
}

/// The answer for a command own mode does not apply yet.
pub fn not_applied_error(command_id: &str, command_type: &str, what: &str) -> Value {
    failed_error(
        command_id,
        command_type,
        format!("tern-server does not apply {what} yet."),
    )
}

/// `withCreationProvenance`: what a client sends is the user's; only the server stamps a link's
/// origin or folds a first message into `thread.create`.
pub fn with_client_provenance(input: &Value) -> Value {
    let mut command = input.clone();
    let Some(object) = command.as_object_mut() else {
        return command;
    };
    let kind = object
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if !matches!(
        kind,
        "thread.create"
            | "message.dispatch"
            | "thread.fork"
            | "thread.merge_back"
            | "delegated_task.request"
            | "subagent.start"
    ) {
        return command;
    }
    if kind == "thread.create" {
        for key in [
            "linkOrigin",
            "delegatedFrom",
            "initialMessage",
            "workflowRun",
        ] {
            object.remove(key);
        }
    }
    let source = object
        .get("creationSource")
        .cloned()
        .unwrap_or_else(|| json!("web"));
    object.insert("createdBy".into(), json!("user"));
    object.insert("creationSource".into(), source);
    command
}

/// For a client's `message.dispatch` that continues a run a restart cut short: that run, and
/// the message without what the server's own continuation takes the place of
/// (`restartContinuationOfRunId` and the notice), as a message own mode decodes.
pub fn restart_continuation(input: &Value) -> Option<(String, Value)> {
    if input["type"] != "message.dispatch" {
        return None;
    }
    let source = input["restartContinuationOfRunId"].as_str()?.to_owned();
    let mut message = input.clone();
    let object = message.as_object_mut()?;
    object.remove("restartContinuationOfRunId");
    object.remove("notification");
    Some((source, message))
}

/// A thread command receipt (`CommandReceiptV2`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Receipt {
    pub thread_id: String,
    pub command_type: String,
    pub result_sequence: i64,
    pub status: String,
    pub error: Option<String>,
}

impl Receipt {
    pub fn accepted(&self) -> bool {
        self.status == "accepted"
    }

    /// What it answers for a command the server's own services dispatch: the sequence, or why it
    /// was refused.
    pub fn outcome(self) -> Result<i64, String> {
        if self.accepted() {
            Ok(self.result_sequence)
        } else {
            Err(self.error.unwrap_or_default())
        }
    }
}

/// `replayCommandReceipt`: the sequence an accepted command got, or why its id answers nothing
/// new: the command was refused before, or another thread's command took the id.
pub fn replay(command: Named<'_>, receipt: &Receipt) -> Result<i64, Cause> {
    if receipt.status == "rejected" {
        let detail = receipt.error.as_deref().unwrap_or("Previously rejected.");
        return Err(Cause {
            name: "OrchestratorCommandPreviouslyRejectedError",
            message: format!(
                "Command {} was previously rejected: {detail}",
                command.command_id
            ),
            cause: None,
        });
    }
    if receipt.thread_id != command.thread_id {
        return Err(Cause {
            name: "OrchestratorCommandIdConflictError",
            message: format!(
                "Command {} was already handled for thread {} and cannot be replayed for {}.",
                command.command_id, receipt.thread_id, command.thread_id
            ),
            cause: None,
        });
    }
    Ok(receipt.result_sequence)
}

/// The error for a thread that runs above the modes its caller may change
/// (`DispatchModeLimit`). No receipt records it, as the user may lower the modes again.
pub fn above_limit(limit: &Limit, thread_id: &str, thread: &Thread) -> Option<Cause> {
    let refusal = limit.refusal(
        thread_id,
        thread.text("runtimeMode").unwrap_or_default(),
        thread.text("interactionMode").unwrap_or_default(),
    )?;
    let Refusal::Caused {
        name,
        message,
        cause,
    } = refusal
    else {
        return None;
    };
    Some(Cause {
        name,
        message,
        cause: Some(cause),
    })
}

/// What a refused command leaves.
#[derive(Debug, Clone, PartialEq)]
pub enum Refused {
    /// Own mode does not apply it yet: nothing is written, so a later version may apply it.
    NotApplied(String),
    /// The command fails without a receipt, so sending it again decides it again.
    Unrecorded(Cause),
    /// `commitRejectedCommand`: a rejected receipt keeps the error's message, so a retry with the
    /// same id gets it too.
    Recorded(Cause),
}

/// The error a refusal becomes, and whether a rejected receipt records it. `dispatchMessage`
/// loads the thread before it decides, so a message to a missing thread leaves no receipt, and
/// neither does an interrupt whose run cannot be interrupted.
pub fn refused(command: Named<'_>, refusal: Refusal) -> Refused {
    match refusal {
        Refusal::NotApplied(what) => Refused::NotApplied(what),
        Refusal::Dispatch(cause) => Refused::Recorded(Cause::dispatch(
            command.command_id,
            command.command_type,
            Some(Value::String(cause)),
        )),
        Refusal::Missing => {
            let cause = Cause::missing(command.thread_id);
            if command.command_type == "message.dispatch" {
                Refused::Unrecorded(cause)
            } else {
                Refused::Recorded(cause)
            }
        }
        Refusal::Failed { name, message } => {
            let cause = Cause {
                name,
                message,
                cause: None,
            };
            if command.command_type == "run.interrupt" {
                Refused::Unrecorded(cause)
            } else {
                Refused::Recorded(cause)
            }
        }
        Refusal::Caused {
            name,
            message,
            cause,
        } => Refused::Recorded(Cause {
            name,
            message,
            cause: Some(cause),
        }),
    }
}

/// What a dispatch did.
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    /// The answer: the receipt's sequence.
    Accepted(i64),
    /// An interrupt that found a terminal run or no active run and wrote nothing.
    InterruptUnchanged {
        run_id: Option<String>,
        status: String,
    },
    Failed(Cause),
    /// Own mode does not apply this yet; nothing was written.
    NotApplied(String),
}

impl From<Result<i64, Cause>> for Outcome {
    fn from(replayed: Result<i64, Cause>) -> Self {
        match replayed {
            Ok(sequence) => Self::Accepted(sequence),
            Err(cause) => Self::Failed(cause),
        }
    }
}

/// What becomes of the uploads a message claimed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Claims {
    /// The files the stored message does not carry are released, as a replayed command's are.
    ReleaseUnused,
    /// The files stay: the failure may have followed a commit that stored them.
    Keep,
    /// Nothing was stored, so every file is released.
    Release,
}

/// What a dispatch that ended with `outcome` does with its message's uploads; `None` is a store
/// that failed.
pub fn claims(outcome: Option<&Outcome>) -> Claims {
    match outcome {
        Some(Outcome::Accepted(_)) => Claims::ReleaseUnused,
        Some(Outcome::Failed(cause)) if cause.name == "OrchestratorDispatchError" => Claims::Keep,
        _ => Claims::Release,
    }
}

/// `ensureCommandTranscripts`: whether the command imports its thread's V1 transcript first, as
/// all do but the read-state commands, which never touch messages.
pub fn imports_transcript(command_type: &str) -> bool {
    !matches!(command_type, "thread.visit" | "thread.mark-unread")
}

/// Whether the command reaches only sessions that are live, so they are read for it.
pub fn reads_live_sessions(command_type: &str) -> bool {
    matches!(command_type, "thread.stop" | "run.interrupt")
}

/// Whether an answer to a runtime request may be one the provider takes as a message, which the
/// request says: it answers questions and does not turn them down.
pub fn may_answer_as_message(decision: Option<&str>, answers: bool) -> bool {
    answers && !declined(decision)
}

/// What a steer asks the provider before it is decided: about the thread's active run or the
/// `target` one, for a new message or the one a `queued` run carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SteerAsk<'a> {
    pub target: Option<&'a str>,
    pub queued: Option<&'a str>,
}

/// What a message asks of the provider: nothing on a fresh context, which joins no run, the
/// active run for one that leaves how it joins to its intent, and the run an explicit steer names.
pub fn message_steer(
    intent: bool,
    fresh_context: bool,
    explicit_target: Option<&str>,
) -> Option<SteerAsk<'_>> {
    if fresh_context {
        None
    } else if intent {
        Some(SteerAsk::default())
    } else {
        explicit_target.map(|target| SteerAsk {
            target: Some(target),
            queued: None,
        })
    }
}

/// How an accepted command looks at the thread's queue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueueStart {
    /// As the latest run's end does.
    RunEnded,
    /// The next run that may start, or the one the user starts.
    Next(Option<String>),
}

/// What an accepted command starts.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FollowUp {
    /// What the command ended or released may let the next queued run start.
    pub queue: Option<QueueStart>,
    /// The project's settle script cleans up after the thread.
    pub settled: bool,
    /// The side chats the command took with it have effects of their own to run.
    pub side_chats: bool,
}

/// What an accepted command starts: `started_run` is the run `queued-run.start` names, and
/// `message_answer` whether an answer went to the provider as a message.
pub fn follow_up(command_type: &str, started_run: Option<&str>, message_answer: bool) -> FollowUp {
    let queue = match command_type {
        "runtime-request.respond" if message_answer => Some(QueueStart::RunEnded),
        "queue.resume" | "queued-run.start" => {
            Some(QueueStart::Next(started_run.map(str::to_owned)))
        }
        "thread.stop" | "run.interrupt" | "queued-run.cancel" => Some(QueueStart::Next(None)),
        _ => None,
    };
    FollowUp {
        queue,
        settled: command_type == "thread.settle",
        side_chats: matches!(
            command_type,
            "thread.delete" | "thread.archive" | "thread.unarchive"
        ),
    }
}

/// What an MCP interruption answers.
pub fn interrupt_result(thread_id: &str, run_id: Option<&str>, status: &str) -> Value {
    json!({"threadId": thread_id, "runId": run_id, "status": status})
}

/// What an accepted interruption answers from the run its own events name: a Stop that names none
/// found nothing to interrupt, and an interrupt always names one, so `None` is an answer that
/// could not be read.
pub fn interrupted(thread_id: &str, stop: bool, run_id: Option<&str>) -> Option<Value> {
    match run_id {
        Some(run_id) => Some(interrupt_result(
            thread_id,
            Some(run_id),
            "interrupt_requested",
        )),
        None if stop => Some(interrupt_result(thread_id, None, "no_active_run")),
        None => None,
    }
}

/// How the ids of the commands a delete, archive or unarchive derives for its thread's side chats
/// start.
pub fn side_chat_prefix(command_id: &str) -> String {
    format!("{command_id}:side-chat:")
}

/// The command upstream derives for a side chat its parent's command takes with it.
pub fn side_chat_command(command_id: &str, side_chat: &str) -> String {
    format!("{}{side_chat}", side_chat_prefix(command_id))
}

/// Why a project's threads were not deleted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CascadeRefusal {
    /// A thread holds something own mode does not delete yet.
    NotApplied(String),
    /// `deleteChildThread` failed: its cause.
    Failed(String),
}

/// The command that deletes a project's thread.
pub fn child_deletion(command_id: &str, thread_id: &str) -> String {
    format!("{command_id}:delete-thread:{thread_id}")
}

/// Whether the project's delete still has this thread to delete: it may have been deleted or
/// moved to another project since the project's threads were listed.
pub fn deletes_child(thread: &Thread, project_id: &str) -> bool {
    !thread.deleted() && thread.text("projectId") == Some(project_id)
}

/// What a thread that refused its deletion does to the project's: nothing for one already gone.
pub fn child_refused(refusal: Refusal) -> Option<CascadeRefusal> {
    match refusal {
        Refusal::Missing => None,
        Refusal::NotApplied(what) => Some(CascadeRefusal::NotApplied(what)),
        Refusal::Dispatch(message)
        | Refusal::Failed { message, .. }
        | Refusal::Caused { message, .. } => Some(CascadeRefusal::Failed(message)),
    }
}

/// Whether the receipt a thread's deletion already had stands for it: only an accepted one of the
/// same thread.
pub fn child_replayed(receipt: Option<Receipt>, thread_id: &str) -> Result<(), CascadeRefusal> {
    match receipt {
        Some(receipt) if receipt.thread_id == thread_id => {
            if receipt.status == "rejected" {
                return Err(CascadeRefusal::Failed(receipt.error.unwrap_or_else(|| {
                    "Thread deletion was previously rejected.".to_owned()
                })));
            }
            Ok(())
        }
        _ => Err(CascadeRefusal::Failed(
            "The thread deletion command ID belongs to a different command.".to_owned(),
        )),
    }
}
