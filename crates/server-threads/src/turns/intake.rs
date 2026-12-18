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
use crate::threads::control;
use crate::threads::decide::{Effect, Event, Plan, Refusal};
use crate::threads::thread::{self, Thread, iso};
use tern_server_threads_model::turns::intake::{
    ACTORS, FRESH_CONTEXT_DETACH_REASON, QueueFacts, QueueMessage, Queued, QueuedIds, RunSelection,
    SOURCES, ShownMessage, Steer, SteerFacts, SteerMessage, UsageLimitFacts, literal,
    reserved_provider_thread, title_set_before_first_message, trimmed,
};
use tern_server_threads_model::turns::{admit, begin};

pub use tern_server_threads_model::turns::intake::{
    Create, Limit, Undecoded, WORKSPACE_PREPARATION_INPUT, decode_create, model_selection,
};
pub(crate) use tern_server_threads_model::turns::intake::{
    SUBAGENT_READ_ONLY, is_native_subagent, item_with_sender, message_with_sender,
    notification_item, previous_work_started_at,
};

/// The `delegatedCompletion` a wake stores, and its text: each task's result
/// (`delegatedCompletionWakeDetail`), or why it is not dispatchable.
fn delegated_completion(
    transaction: &Transaction<'_>,
    thread_id: &str,
    message: &Message,
    requested: &Value,
    retry: bool,
) -> rusqlite::Result<Result<(Value, String), Refusal>> {
    use crate::threads::delegation::completion;
    if let Err(refusal) =
        admit::completion_sender(&message.created_by, &message.creation_source, message.queue)
    {
        return Ok(Err(refusal));
    }
    let runs = control::runs(transaction, thread_id)?;
    let parent_run = runs
        .iter()
        .find(|run| run.get("id") == requested.get("parentRunId"));
    let delivery = match admit::open_delivery(parent_run, requested, &message.message_id) {
        Some(delivery)
            if retry
                || control::message(transaction, thread_id, &message.message_id)?.is_none() =>
        {
            delivery
        }
        _ => {
            return Ok(Err(Refusal::Dispatch(admit::COMPLETION_GONE.to_owned())));
        }
    };
    let (record, task_ids) = admit::completion(requested, delivery);
    let tasks = completion::tasks_of(transaction, thread_id)?;
    Ok(Ok((record, completion::wake_detail(&task_ids, &tasks))))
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

/// `resolveDeliveryIntent`, `resolveMessageDispatchIntent`, and the steer branches of
/// `dispatchMessage` and `dispatchSteerIntoRun`, for a user's message to the active `run`.
fn steer_mode(
    transaction: &Transaction<'_>,
    thread_id: &str,
    message: &Message,
    intent: &str,
    run: &Map<String, Value>,
    model_selection: &Value,
) -> rusqlite::Result<Result<Steer, Refusal>> {
    let text = |key: &str| run.get(key).and_then(Value::as_str).unwrap_or_default();
    let (run_id, status) = (text("id"), text("status"));
    let turn_running = super::steer::turn_running(transaction, thread_id, run)?;
    let session_turns = session_turn_capabilities(transaction, run)?;
    let target_message = match run.get("userMessageId").and_then(Value::as_str) {
        Some(id) => control::message(transaction, thread_id, id)?,
        None => None,
    };
    let latest_turn_status = if matches!(status, "running" | "waiting") {
        transaction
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
            .optional()?
    } else {
        None
    };
    let stopped = super::steer::stop_reached(transaction, thread_id, run_id)?;
    let own_message_queued = if matches!(intent, "auto" | "queue") && message.created_by == "agent"
    {
        own_message_queued(
            transaction,
            thread_id,
            message.sender_thread_id.as_deref(),
            intent == "queue",
        )?
    } else {
        false
    };
    let has_session: bool = transaction
        .prepare_cached(
            "SELECT EXISTS (SELECT 1 FROM orchestration_v2_projection_provider_threads \
             WHERE provider_thread_id = ?1 \
               AND json_extract(payload_json, '$.providerSessionId') IS NOT NULL)",
        )?
        .query_row([text("providerThreadId")], |row| row.get(0))?;
    let turn_started_modes = if message.limit.is_some() {
        turn_started_modes(transaction, text("activeAttemptId"))?
    } else {
        ("full-access".to_owned(), "default".to_owned())
    };
    let steer_message = SteerMessage {
        text: &message.text,
        attachments: &message.attachments,
        created_by: &message.created_by,
        limit: message.limit.as_ref(),
        steer: message.steer.as_ref(),
    };
    let facts = SteerFacts {
        turn_running,
        session_turns,
        target_message,
        latest_turn_status,
        stopped,
        own_message_queued,
        has_session,
        turn_started_modes,
    };
    Ok(tern_server_threads_model::turns::intake::steer_mode(
        thread_id,
        &steer_message,
        intent,
        run,
        model_selection,
        &facts,
    ))
}

/// Who sent `message`, and how it asked to be delivered.
fn sender(message: &Message) -> admit::Sender<'_> {
    admit::Sender {
        created_by: &message.created_by,
        creation_source: &message.creation_source,
        sender_thread_id: message.sender_thread_id.as_deref(),
        explicit_queue: message.explicit_queue,
        scheduled: message.scheduled_task_id.is_some(),
        explicit_steer: message.explicit_steer.is_some(),
        fresh_context: message.fresh_context,
    }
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

/// What intake needs to know of the providers: each instance's driver, from the settings, and
/// whether a bridge can run turns.
pub trait Providers {
    /// The driver of an instance the bridge hosts, or why own mode does not run it.
    fn driver(&self, instance_id: &str) -> Result<String, String>;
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
    Ok(tern_server_threads_model::turns::intake::create(
        exists, thread_id, create, now,
    ))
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
    let user_messages = transaction
        .prepare_cached(
            "SELECT json_extract(payload_json, '$.messageId'), \
             json_extract(payload_json, '$.inputIntent'), status, \
             json_extract(payload_json, '$.text'), \
             COALESCE(json_array_length(payload_json, '$.attachments'), 0) \
             FROM orchestration_v2_projection_turn_items \
             WHERE thread_id = ?1 AND type = 'user_message'",
        )?
        .query_map([thread_id], |row| {
            Ok(ShownMessage {
                message_id: row.get(0)?,
                input_intent: row.get(1)?,
                status: row.get(2)?,
                text: row.get(3)?,
                attachment_count: row.get(4)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let runs = transaction
        .prepare_cached(
            "SELECT ordinal, status, json_extract(payload_json, '$.modelSelection'), \
             json_extract(payload_json, '$.userMessageId'), \
             json_type(payload_json, '$.contextHandoffId') IN ('text'), \
             json_extract(payload_json, '$.completedAt') \
             FROM orchestration_v2_projection_runs WHERE thread_id = ?1",
        )?
        .query_map([thread_id], |row| {
            let selection: Option<String> = row.get(2)?;
            Ok(RunSelection {
                ordinal: row.get(0)?,
                status: row.get(1)?,
                model_selection: selection
                    .and_then(|selection| serde_json::from_str::<Value>(&selection).ok()),
                user_message_id: row.get(3)?,
                has_context_handoff: row.get(4)?,
                completed_at: row.get(5)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(tern_server_threads_model::turns::intake::model_switch_since(&user_messages, &runs, to))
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
        .and_then(|shell| shell["lastErrorClass"].as_str())
        .map(str::to_owned);
    let has_pending_request: bool = transaction
        .prepare_cached(
            "SELECT EXISTS (SELECT 1 FROM orchestration_v2_projection_runtime_requests \
             WHERE thread_id = ?1 AND status = 'pending')",
        )?
        .query_row([thread_id], |row| row.get(0))?;
    let facts = UsageLimitFacts {
        latest_failed_run_id: run
            .and_then(|r| r.get("id"))
            .and_then(Value::as_str)
            .map(str::to_owned),
        latest_failed_run_provider_instance_id: run
            .and_then(|r| r.get("providerInstanceId"))
            .and_then(Value::as_str)
            .map(str::to_owned),
        failure_class: failure
            .as_ref()
            .and_then(|f| f.get("class"))
            .and_then(Value::as_str)
            .map(str::to_owned),
        failure_reset_at: failure
            .as_ref()
            .and_then(|f| f.get("resetAt"))
            .and_then(Value::as_str)
            .map(str::to_owned),
        shell_last_error_class,
        has_pending_request,
    };
    Ok(
        tern_server_threads_model::turns::intake::usage_limit_continuation(
            thread_id, command_id, thread, source, request_id, &facts, now,
        ),
    )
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
    decide_message(
        transaction,
        thread_id,
        command_id,
        message,
        providers,
        now,
        None,
    )
}

/// Only the effect worker can retry a recorded steer. These fields never
/// come from a client command.
pub(crate) struct Retry<'a> {
    pub source: &'a str,
    pub declined: bool,
    pub after: Option<i64>,
    pub selection: Option<&'a Value>,
}

type Record = Map<String, Value>;

/// Preserve earlier steers even if their retry runs have newer ordinals.
fn retry_position(
    tx: &Transaction<'_>,
    thread: &str,
    message: &str,
    after: i64,
    queued: &[(&Record, Record)],
) -> rusqlite::Result<i64> {
    let mut query = tx.prepare_cached(
        "SELECT json_extract(payload_json,'$.messageId') FROM orchestration_v2_projection_turn_items
         WHERE thread_id=?1 AND type='user_message' AND ordinal < (
           SELECT ordinal FROM orchestration_v2_projection_turn_items
           WHERE thread_id=?1 AND type='user_message' AND json_extract(payload_json,'$.messageId')=?2
         )")?;
    let earlier = query
        .query_map([thread, message], |row| row.get::<_, Option<String>>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .flatten()
        .collect::<std::collections::HashSet<_>>();
    Ok(admit::queue_position(queued.iter().filter_map(
        |(run, _)| {
            (run.get("ordinal")
                .and_then(Value::as_i64)
                .is_some_and(|n| n <= after)
                || run
                    .get("userMessageId")
                    .and_then(Value::as_str)
                    .is_some_and(|id| earlier.contains(id)))
            .then_some(*run)
        },
    )))
}

pub(crate) fn decide_message(
    transaction: &Transaction<'_>,
    thread_id: &str,
    command_id: &str,
    message: &Message,
    providers: &dyn Providers,
    now: i64,
    retry: Option<Retry<'_>>,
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
    let declined = retry.as_ref().is_some_and(|r| r.declined);
    if let Some(retry) = &retry
        && retry.declined
        && (thread.archived()
            || thread.deleted()
            || super::steer::stop_reached(transaction, thread_id, retry.source)?)
    {
        return Ok(Ok(Plan::default()));
    }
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
    // A fork of a run takes messages, and so does a side chat; child threads do not yet.
    let lineage = match admit::standing(&thread, super::ids::is_delegated_task_thread(thread_id)) {
        Ok(lineage) => lineage,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let side_chat = lineage.side_chat;
    let runs = control::runs(transaction, thread_id)?;
    let active_run = runs.iter().find(|run| control::is_active(run));
    // `continuedTaskId`: a child may queue work for itself during its turn, or
    // resume the run interrupted by a restart. Neither creates a follow-up.
    let source = if let Some(source) = message.restart_continuation_of.as_deref() {
        runs.iter().find(|run| run["id"] == source)
    } else if message.sender_thread_id.as_deref() == Some(thread_id)
        && message.created_by == "agent"
        && message.creation_source == "mcp"
        && message.explicit_queue
        && message.queue
        && message.limit.is_some()
        && message.scheduled_task_id.is_none()
        && message.explicit_steer.is_none()
    {
        active_run
    } else {
        None
    };
    let needs_owner =
        lineage.delegated_child && !runs.is_empty() && message.delegated_completion.is_none();
    let ownership = if needs_owner {
        crate::threads::delegation::followup::owner(transaction, &thread, message, &runs, source)?
    } else {
        None
    };
    let follow_up = needs_owner && ownership.is_none();
    if let Err(refusal) = lineage.admits(follow_up) {
        return Ok(Err(refusal));
    }
    // A delegated completion's wake reports the results of the tasks its delivery names, while
    // that delivery is still the cohort's.
    let delegated_completion = match &message.delegated_completion {
        None => None,
        Some(requested) => {
            match delegated_completion(transaction, thread_id, message, requested, retry.is_some())?
            {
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
    if let Err(refusal) = admit::length(text) {
        return Ok(Err(refusal));
    }

    let run_text = |run: &Map<String, Value>, key: &str| {
        run.get(key).and_then(Value::as_str).map(str::to_owned)
    };
    let ordinal_of =
        |run: &Map<String, Value>| run.get("ordinal").and_then(Value::as_i64).unwrap_or(0);
    let sender = sender(message);
    let fresh = message.fresh_context;
    // `resolveMessageDispatch`: a message to a thread with a run under way queues behind it,
    // unless its delivery intent steers the run's turn.
    // A delivery intent decides how the message joins the active run; without one, an agent's
    // explicit `steer_active` or `restart_active` names the run it steers. A fresh send never
    // joins a running turn.
    let explicit = match admit::explicit(
        &runs,
        message.delivery_intent.as_deref(),
        message.explicit_steer.as_ref(),
    ) {
        Ok(explicit) => explicit,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let steering = admit::steering(
        message.delivery_intent.as_deref(),
        active_run,
        sender.queued_report(thread_id),
        explicit,
    );
    let mut join = admit::Join::default();
    if let (Some((intent, run)), false) = (steering, fresh) {
        let selection = thread.get("modelSelection").cloned().unwrap_or(Value::Null);
        let steer = steer_mode(transaction, thread_id, message, intent, run, &selection)?;
        join = match admit::join(intent, run, steer) {
            Ok(join) => join,
            Err(refusal) => return Ok(Err(refusal)),
        };
    }
    let admit::Join {
        restart: steer_target,
        // `steerWhenReadyRunId`: a steer for a turn that has not started waits for it in the
        // queue.
        park_on,
        selection_changed,
    } = join;
    let queue_behind = if steer_target.is_some() {
        None
    } else {
        active_run.or_else(|| {
            retry
                .as_ref()
                .filter(|r| r.declined)
                .and_then(|r| runs.iter().find(|run| run["id"] == r.source))
        })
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
    let model_selection = retry
        .as_ref()
        .and_then(|r| r.selection)
        .or_else(|| thread.get("modelSelection"))
        .cloned()
        .unwrap_or(Value::Null);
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
    let (active, instance_changed) = match admit::reused(dispatched.as_ref(), &instance, fresh) {
        Ok(reused) => reused,
        Err(refusal) => return Ok(Err(refusal)),
    };

    let switching = instance_changed && !fresh;
    // The selection may have changed while an ordinary handoff was being prepared.
    if switching
        && message.scheduled_task_id.is_none()
        && let Some(active) = &dispatched
        && !matches!(
            super::switch::google_switch(active, &instance, Some(&driver)),
            Ok(None)
        )
    {
        return Ok(Err(Refusal::Dispatch(
            super::switch::ACCOUNT_CHANGED.into(),
        )));
    }
    // `legacyImportRecoveryHandoff`: the switch path hands an imported transcript over too.
    if switching && super::imported::before_first_completed_run(transaction, thread_id)? {
        return Ok(Err(not_applied(
            "a provider switch on an imported thread before its first completed turn",
        )));
    }
    // A message wakes a settled thread, and one someone sent ends its snooze; background wakes
    // and scheduled runs continue work the user snoozed.
    let automatic_wake = message.notification.is_some()
        || message.delegated_completion.is_some()
        || message.scheduled_task_id.is_some();
    let mut events =
        match admit::visit_and_wake(&mut thread, thread_id, !maintenance, automatic_wake, now) {
            Ok(events) => events,
            Err(refusal) => return Ok(Err(refusal)),
        };
    if let Some((target, policy)) = steer_target {
        let at = iso(jiff::Timestamp::now().as_millisecond().max(now));
        let selection_event = match admit::selection_event(
            &mut thread,
            thread_id,
            selection_changed,
            &model_selection,
            &instance,
            &at,
        ) {
            Ok(event) => event,
            Err(refusal) => return Ok(Err(refusal)),
        };
        let mut plan = super::steer::restart(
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
        )?;
        if let Ok(plan) = &mut plan
            && let Some(owner) = &ownership
        {
            crate::threads::delegation::followup::record(
                owner,
                transaction,
                command_id,
                message,
                &driver,
                &mut plan.events,
            )?;
        }
        return Ok(plan);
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
        match admit::retitle(
            &mut thread,
            thread_id,
            command_id,
            &message.message_id,
            message.title_seed.as_deref(),
            now,
        ) {
            Ok((event, effect)) => {
                events.push(event);
                effects.push(effect);
            }
            Err(refusal) => return Ok(Err(refusal)),
        }
    }
    let at = jiff::Timestamp::now().as_millisecond().max(now);
    let now = iso(at);
    let ordinal = runs.iter().map(ordinal_of).max().unwrap_or(0) + 1;
    let run_id = ids::run(thread_id, ordinal);
    // A person's message from a client releases the held queue.
    let releases = admit::releases(
        thread_id,
        queued_messages.iter().map(|(run, _)| *run),
        sender.person() && !declined,
        &now,
    );
    let released = releases.len();
    events.extend(releases);
    if let Err(refusal) = admit::waits(
        switching,
        queue_behind.is_some(),
        message.prepare.is_some(),
        message.restart_continuation_of.is_some(),
    ) {
        return Ok(Err(refusal));
    }
    if let Some(behind) = queue_behind {
        let attempt_id = ids::run_attempt(&run_id, 1);
        let root_node_id = ids::root_node(&run_id);
        let scope_id = ids::root_scope(thread_id);
        let pending_provider_thread = ids::provider_thread(&driver, &format!("pending:{run_id}"));
        let insertion = retry
            .as_ref()
            .and_then(|r| r.after)
            .map(|after| {
                retry_position(
                    transaction,
                    thread_id,
                    &message.message_id,
                    after,
                    &queued_messages,
                )
            })
            .transpose()?;
        let queued = Queued {
            thread_id,
            message: queue_message(message),
            behind,
            instance: &instance,
            model_selection: &model_selection,
            cwd: &cwd,
            run_id: &run_id,
            ordinal,
            driver: &driver,
            held: released == 0 && queued_messages.iter().any(|(run, _)| admit::held(run)),
            park_on: park_on.as_deref(),
            position: insertion.unwrap_or_else(|| {
                admit::queue_position(queued_messages.iter().map(|(run, _)| *run))
            }),
            now: &now,
            text,
            completion: delegated_completion
                .as_ref()
                .map(|(completion, _)| completion),
            ids: QueuedIds {
                attempt: &attempt_id,
                root_node: &root_node_id,
                scope: &scope_id,
                pending_provider_thread: &pending_provider_thread,
            },
        };
        let mut plan = queue(transaction, &queued, active, events, effects)?;
        if let Ok(plan) = &mut plan
            && let Some(retry) = &retry
            && let Some(stored) = plan.events.iter_mut().find(|e| {
                e.kind == "message.updated"
                    && e.payload.get("id") == Some(&json!(message.message_id))
            })
        {
            if retry.selection.is_some() {
                stored.payload.shift_remove("followsThreadSelection");
            }
            if let Some(notification) = &message.notification {
                stored
                    .payload
                    .insert("notification".into(), notification.clone());
            }
        }
        if let Ok(plan) = &mut plan
            && let Some(position) = insertion
        {
            for (run, _) in &queued_messages {
                let current = run
                    .get("queuePosition")
                    .and_then(Value::as_i64)
                    .unwrap_or_else(|| ordinal_of(run));
                if current >= position {
                    let mut shifted = (*run).clone();
                    shifted.insert("queuePosition".into(), json!(current + 1));
                    if released > 0 && admit::held(run) {
                        shifted.insert("queueHeld".into(), json!(false));
                    }
                    plan.events
                        .push(crate::threads::delegation::completion::run_event(
                            thread_id, shifted, &now,
                        ));
                }
            }
        }
        if let Ok(plan) = &mut plan
            && let Some(owner) = &ownership
        {
            crate::threads::delegation::followup::record(
                owner,
                transaction,
                command_id,
                message,
                &driver,
                &mut plan.events,
            )?;
        }
        return Ok(plan);
    }
    if let Err(refusal) = admit::fresh_over_fork(fresh, pending_fork.is_some()) {
        return Ok(Err(refusal));
    }
    let switch = if switching {
        let switch = super::switch::read(transaction, thread_id, &instance)?;
        let target_id = match &switch.target {
            Some(target) => target["id"].as_str().unwrap_or_default().to_owned(),
            None => ids::provider_thread(&driver, &format!("pending:{run_id}")),
        };
        let prepared = match admit::switch_handoff(
            message.switch.as_ref(),
            !switch.covered.is_empty(),
            ordinal,
            &switch.covered_ids(),
            &target_id,
        ) {
            Ok(prepared) => prepared,
            Err(refusal) => return Ok(Err(refusal)),
        };
        Some((switch, prepared))
    } else {
        None
    };
    // A side chat opened during its parent's first turn has no source run: the digest of the
    // parent's history is its whole context.
    let without_source = match admit::sourceless(side_chat, pending_fork.as_ref()) {
        Ok(without_source) => without_source,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let fork = match &pending_fork {
        None => None,
        Some(_) if without_source => None,
        Some(transfer) => {
            let source = match super::fork::source(transaction, transfer)? {
                Ok(source) => source,
                Err(cause) => return Ok(Err(Refusal::Dispatch(cause))),
            };
            let transfer_id = transfer["id"].as_str().unwrap_or_default();
            match admit::fork_handoff(message.fork.as_ref(), ordinal, transfer_id) {
                Ok(prepared) => Some((transfer, source, prepared)),
                Err(refusal) => return Ok(Err(refusal)),
            }
        }
    };
    // `switching` or a fork: the path that hands context over.
    let handing_over = switching || fork.is_some() || without_source;
    let target = match admit::decoded(
        switch
            .as_ref()
            .and_then(|(switch, _)| switch.target.as_ref()),
    ) {
        Ok(target) => target,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let session = ids::provider_session(&instance, thread_id);
    let pending = ids::provider_thread(&driver, &format!("pending:{run_id}"));
    let (provider_thread_id, mut provider_thread) = begin::destination(
        active.or(target),
        &begin::Destination {
            instance: &instance,
            driver: &driver,
            thread_id,
            ordinal,
            now: &now,
            switching,
            session: &session,
            pending: &pending,
        },
    );
    if provider_thread["providerSessionId"].is_null() {
        return Ok(Err(not_applied("a provider thread without a session")));
    }
    // `shouldPrepareLegacyImportHandoff`: an imported transcript, handed to the first turn.
    let legacy = if handing_over || fresh {
        None
    } else {
        match admit::import_handoff(
            super::imported::need(transaction, thread_id)?.is_some(),
            message.import.as_ref(),
            ordinal,
            &provider_thread_id,
        ) {
            Ok(legacy) => legacy,
            Err(refusal) => return Ok(Err(refusal)),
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
    let fork_handoff = fork
        .as_ref()
        .filter(|(_, _, prepared)| !prepared.native)
        .map(|(_, _, prepared)| &prepared.handoff);
    let switch_handoff = switch
        .as_ref()
        .and_then(|(_, prepared)| prepared.as_ref())
        .map(|prepared| &prepared.handoff);
    if handing_over {
        begin::hand_over(
            &mut provider_thread,
            ordinal,
            [fork_handoff, side_chat_handoff.as_ref(), switch_handoff],
            &now,
        );
    }
    let prepared_switch = match &switch {
        Some((switch, Some(prepared))) => {
            #[expect(
                clippy::expect_used,
                reason = "the prepared switch requires covered runs, which read only builds when latest exists"
            )]
            let latest = switch.latest.as_ref().expect("covered runs have a latest");
            let base_point = match &switch.target_last {
                Some(run) => super::switch::source_point(transaction, thread_id, run)?,
                None => Value::Null,
            };
            Some(begin::SwitchHandoff {
                transfer_id: &prepared.transfer_id,
                handoff: &prepared.handoff,
                source_instance: &latest["providerInstanceId"],
                source_point: super::switch::source_point(transaction, thread_id, latest)?,
                base_point,
            })
        }
        _ => None,
    };
    let wakes = message.restart_continuation_of.is_some()
        || message.notification.is_some()
        || message.delegated_completion.is_some()
        || (sender.agent_sent() && delegated_to_sender(transaction, thread_id, message)?);
    let wake_notice = match &delegated_completion {
        Some((completion, _)) => crate::threads::delegation::completion::wake_notification(
            transaction,
            thread_id,
            completion,
        )?,
        None => None,
    };
    let attempt_id = ids::run_attempt(&run_id, 1);
    let root_node_id = ids::root_node(&run_id);
    let scope_id = ids::root_scope(thread_id);
    let message_item = ids::message_item(&message.message_id);
    let preparation_item = ids::provider_item(&driver, &format!("workspace-preparation:{run_id}"));
    events.extend(begin::rows(begin::Begin {
        thread_id,
        run_id: &run_id,
        ordinal,
        instance: &instance,
        driver: &driver,
        model_selection: &model_selection,
        cwd: &cwd,
        now: &now,
        message: begin::BeginMessage {
            message_id: &message.message_id,
            created_by: &message.created_by,
            creation_source: &message.creation_source,
            scheduled_task_id: message.scheduled_task_id.as_deref(),
            attachments: &message.attachments,
            sender_thread_id: message.sender_thread_id.as_deref(),
            context: message.context.as_ref(),
            prepare: message.prepare.as_ref(),
            restart_continuation_of: message.restart_continuation_of.as_deref(),
            manual_continuation_of: message.manual_continuation_of.as_deref(),
            usage_limit_continuation_of: message.usage_limit_continuation_of.as_deref(),
            fresh_context: fresh,
        },
        ids: begin::BeginIds {
            attempt: &attempt_id,
            root_node: &root_node_id,
            scope: &scope_id,
            message_item: &message_item,
            preparation_item: &preparation_item,
            signal: ids::run_signal_item,
        },
        text: stored_text,
        notification: stored_notification.as_ref(),
        completion: delegated_completion
            .as_ref()
            .map(|(completion, _)| completion),
        wake_notice,
        wakes,
        runs: &runs,
        provider_thread_id: &provider_thread_id,
        provider_thread,
        handing_over,
        side_chat,
        legacy: legacy.as_ref(),
        fork: fork
            .as_ref()
            .map(|(transfer, source, prepared)| begin::BeginFork {
                transfer,
                source_run: &source.run,
                native: prepared.native,
                handoff: &prepared.handoff,
            }),
        sourceless: pending_fork.as_ref().filter(|_| without_source),
        side_chat_handoff: side_chat_handoff.as_ref(),
        switch: switch.as_ref().map(|(switch, _)| begin::BeginSwitch {
            covered: &switch.covered,
            prepared: prepared_switch,
        }),
        superseded: superseded_fork
            .as_ref()
            .map(|transfer| super::fork::superseded(transfer, &now)),
        model_switch,
    }));
    if message.prepare.is_none() {
        if switching {
            let background = crate::threads::records::read(transaction, thread_id)?.background_work;
            let bound = crate::threads::records::bound_sessions(transaction, thread_id)?;
            let released = admit::switch_releases(&bound, &instance, background);
            let (detached, detaches) = admit::detaches(
                thread_id,
                command_id,
                &released,
                &now,
                "Provider or model selection changed.",
            );
            events.extend(detached);
            effects.extend(detaches);
        }
        if fresh {
            let active_session = dispatched
                .as_ref()
                .and_then(|thread| thread.get("providerSessionId"))
                .and_then(Value::as_str);
            let bound = crate::threads::records::bound_sessions(transaction, thread_id)?;
            let candidates =
                admit::fresh_candidates(&bound, instance_changed, &instance, active_session);
            let ends_background = crate::threads::records::ends_background_work(
                transaction,
                thread_id,
                candidates.iter().map(|session| &*session.id),
            )?;
            let released = match admit::fresh_releases(
                candidates,
                ends_background,
                message.scheduled_task_id.is_some(),
                provider_thread_session.as_deref(),
            ) {
                Ok(released) => released,
                Err(refusal) => return Ok(Err(refusal)),
            };
            let (detached, detaches) = admit::detaches(
                thread_id,
                command_id,
                &released,
                &now,
                FRESH_CONTEXT_DETACH_REASON,
            );
            events.extend(detached);
            effects.extend(detaches);
        }
        effects.push(admit::start_effect(command_id, &run_id));
    }
    if let Some(owner) = &ownership {
        crate::threads::delegation::followup::record(
            owner,
            transaction,
            command_id,
            message,
            &driver,
            &mut events,
        )?;
    }
    Ok(Ok(Plan {
        events,
        effects,
        ..Plan::default()
    }))
}

/// The parts of `message` the queue branch stores.
fn queue_message(message: &Message) -> QueueMessage<'_> {
    QueueMessage {
        message_id: &message.message_id,
        created_by: &message.created_by,
        creation_source: &message.creation_source,
        scheduled_task_id: message.scheduled_task_id.as_deref(),
        attachments: &message.attachments,
        sender_thread_id: message.sender_thread_id.as_deref(),
        context: message.context.as_ref(),
        notification: message.notification.as_ref(),
        fresh_context: message.fresh_context,
        explicit_queue: message.explicit_queue,
    }
}

/// The queue branch of `dispatchMessage`, with the provider thread the run goes to and its
/// session's queue support read for `tern_server_threads_model`'s `turns::intake::queue`.
/// `active` is the thread's active provider thread, decoded.
fn queue(
    transaction: &Transaction<'_>,
    queued: &Queued<'_>,
    active: Option<Map<String, Value>>,
    events: Vec<Event>,
    effects: Vec<Effect>,
) -> rusqlite::Result<Result<Plan, Refusal>> {
    let reserved = reserved_provider_thread(queued);
    let provider_thread = match (&reserved, active) {
        (Some(reserved), _) => Some(reserved.clone()),
        (None, Some(active)) => Some(active),
        (None, None) => match queued
            .behind
            .get("providerThreadId")
            .and_then(Value::as_str)
        {
            Some(id) => control::provider_thread(transaction, id)?,
            None => None,
        },
    };
    let session_queues = match provider_thread
        .as_ref()
        .and_then(|thread| thread.get("providerSessionId"))
        .and_then(Value::as_str)
    {
        Some(session_id) => transaction
            .prepare_cached(
                "SELECT json_extract(payload_json, '$.capabilities.turns.supportsQueuedMessages') \
                 FROM orchestration_v2_projection_provider_sessions WHERE provider_session_id = ?1",
            )?
            .query_row([session_id], |row| row.get(0))
            .optional()?,
        None => None,
    };
    let facts = QueueFacts {
        provider_thread,
        session_queues,
    };
    Ok(tern_server_threads_model::turns::intake::queue(
        queued, reserved, facts, events, effects,
    ))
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

#[cfg(test)]
pub(crate) mod tests;
