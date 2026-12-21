//! `orchestration.dispatchCommand` in own mode: the thread commands tern sends, written as
//! upstream writes them (`docs/server-orchestration.md`, "Thread commands in own mode").
//!
//! Ported from `ws.ts` (the handler and its error answer), `Orchestrator.ts`
//! (`dispatchWithReceiptEffect`, `replayCommandReceipt`), `EventSink.ts` (`commitCommand`,
//! `commitRejectedCommand`), `ProjectionStore.ts` (`apply` for thread events) and
//! `EffectOutbox.ts` (`enqueue`, `cancelUnsettled`). A command's events, its thread row, its
//! effects and its receipt commit in one transaction; a refused command leaves a rejected
//! receipt, so a retry with the same id gets the first answer. The effects then run in Rust
//! (`effects`), as upstream's effect worker runs them.
//!
//! `orchestration.launchThread` commits `thread.create` with its first message (`launch`).
//!
//! One connection serves every command, so commands commit one at a time, which also stands in
//! for upstream's per-thread locks.

pub mod agents;
pub mod batch_creation;
pub(crate) mod command;
mod continuations;
pub mod control;
pub(crate) mod decide;
pub mod delegation;
pub(crate) mod effects;
pub mod issues;
pub mod launch;
pub mod legacy_worktrees;
pub mod limit_recovery;
pub mod metadata;
pub mod pull_requests;
pub mod watches;
pub use tern_server_store::purge;
pub mod pull_request_sync;
pub mod pull_request_watch;
pub(crate) mod records;
pub mod scratch;
mod settlement;
mod subagent_stop;
pub use tern_server_projection::thread;
mod titles;
pub mod workspace;

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;

use jiff::Timestamp;
use rusqlite::{OptionalExtension, Transaction, params};
use serde_json::{Map, Value, json};
use tern_server_text_generation::TextGeneration;

use self::command::Refused;
pub use self::command::{Command, Kind};
use self::decide::{Event, Plan, Refusal};
use self::thread::iso;
use super::assets::claims;
use super::db::Database;
use super::turns::write::{self, Domain, Writer};
use super::turns::{Turns, intake};

pub use self::decide::plan_deletion;

/// The commands only the server sends.
fn internal(
    transaction: &Transaction<'_>,
    command: &Command,
    live: &HashSet<String>,
    now: i64,
) -> rusqlite::Result<Result<Plan, Refusal>> {
    match &command.kind {
        Kind::BackgroundWorkSettle {
            provider_thread_id,
            provider_turn_id,
        } => control::background_settle(
            transaction,
            command,
            provider_thread_id,
            provider_turn_id,
            live,
            now,
        ),
        Kind::DeliveryFail { request_id } => {
            control::delivery_fail(transaction, command, request_id, now)
        }
        Kind::RollbackFail {
            request_id,
            message,
        } => {
            super::turns::rollback::fail(transaction, &command.thread_id, request_id, message, now)
        }
        _ => unreachable!("a client's command"),
    }
}

/// The generic message upstream's answer falls back to.
const GENERIC_MESSAGE: &str = "Failed to dispatch orchestration V2 command";

pub struct Threads {
    db: Arc<Database>,
    legacy: Arc<super::legacy::Legacy>,
    /// `userdata`, where attachments and the database live.
    state_dir: PathBuf,
    /// What runs the turns a message starts.
    turns: Arc<Turns>,
    /// Where a message's uploads are claimed.
    assets: Arc<super::assets::Assets>,
    /// Titles, branch names, commit messages and pull request text (`tern-server-text-generation`).
    text_generation: Arc<TextGeneration>,
    /// A launch's worktrees (`tern-server-vcs`).
    worktrees: Arc<tern_server_vcs::worktrees::Worktrees>,
    /// The launches whose run is being prepared.
    preparations: launch::Preparations,
    /// The settle script slot, one script at a time.
    settle_scripts: settlement::SettleScripts,
    /// The continuations providers offered that are still being dispatched.
    continuations: continuations::Continuations,
    /// Wakes the settlement sweep before its minute is up, when a pull request's state changed.
    settle_wake: tokio::sync::Notify,
    /// Whether automatic settlement runs, which the sweeps of one thread follow (`settlement`).
    settling: std::sync::atomic::AtomicBool,
    /// Held by each sweep, so two never settle the same thread (`settlement`).
    sweeping: tokio::sync::Mutex<()>,
    /// Whether the delegated tasks' reactions follow the events (`delegation`).
    delegations_followed: std::sync::atomic::AtomicBool,
}

/// An error upstream's RPC encodes as a `Schema.Defect`: its name, message and cause.
#[derive(Debug, Clone, PartialEq)]
pub struct Cause {
    pub name: &'static str,
    pub message: String,
    pub cause: Option<Value>,
}

impl Cause {
    fn to_json(&self) -> Value {
        let mut value = json!({ "name": self.name, "message": self.message });
        if let Some(cause) = &self.cause {
            value["cause"] = cause.clone();
        }
        value
    }

    fn dispatch(command: &Command, cause: Option<String>) -> Self {
        Self {
            name: "OrchestratorDispatchError",
            message: format!(
                "Failed to dispatch orchestration command {} ({}).",
                command.kind_name(),
                command.command_id
            ),
            cause: cause.map(Value::String),
        }
    }

    fn missing(thread_id: &str) -> Self {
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

pub use tern_server_wire::Answer;

/// What a dispatch did.
#[derive(Debug)]
enum Outcome {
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

fn interrupt_result(thread_id: &str, run_id: Option<&str>, status: &str) -> Value {
    json!({"threadId": thread_id, "runId": run_id, "status": status})
}

const USER_FACING_SKIPPED: &[&str] = &[
    GENERIC_MESSAGE,
    "Failed to dispatch orchestration command ",
    "Provider adapter failed while dispatching orchestration command ",
];

/// `collectErrorMessages` over an encoded error.
fn collect_messages(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::String(text) => {
            let text = tern_server_wire::schema::js_trim(text);
            if !text.is_empty() {
                out.push(text.to_owned());
            }
        }
        Value::Object(object) => {
            if let Some(message) = object
                .get("message")
                .and_then(Value::as_str)
                .map(tern_server_wire::schema::js_trim)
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

/// `userFacingDispatchErrorMessage`: the last message that is not a generic one.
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
fn dispatch_error(command_id: &str, command_type: &str, cause: &Value) -> Value {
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

/// For a client's `message.dispatch` that continues a run a restart cut short: that run, and
/// the message without what the server's own continuation takes the place of
/// (`restartContinuationOfRunId` and the notice), as a message own mode decodes.
fn restart_continuation(input: &Value) -> Option<(String, Value)> {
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

/// The answer for a command own mode does not apply yet.
fn not_applied_error(command_id: &str, command_type: &str, what: &str) -> Value {
    let cause = json!({
        "name": "OrchestratorDispatchError",
        "message": format!("Failed to dispatch orchestration command {command_type} ({command_id})."),
        "cause": format!("tern-server does not apply {what} yet."),
    });
    dispatch_error(command_id, command_type, &cause)
}

/// A thread command receipt (`CommandReceiptV2`).
struct Receipt {
    thread_id: String,
    command_type: String,
    result_sequence: i64,
    status: String,
    error: Option<String>,
}

/// `getByCommandId`: only a thread command's receipt.
fn read_receipt(
    transaction: &Transaction<'_>,
    command_id: &str,
) -> rusqlite::Result<Option<Receipt>> {
    transaction
        .prepare_cached(
            "SELECT aggregate_id, result_sequence, status, error, command_type \
             FROM orchestration_command_receipts \
             WHERE command_id = ?1 AND aggregate_kind = 'thread'",
        )?
        .query_row([command_id], |row| {
            Ok(Receipt {
                thread_id: row.get(0)?,
                result_sequence: row.get(1)?,
                status: row.get(2)?,
                error: row.get(3)?,
                command_type: row.get(4)?,
            })
        })
        .optional()
}

/// `insertIfAbsent`: whether this receipt is the first for its command id.
fn insert_receipt(
    transaction: &Transaction<'_>,
    command_id: &str,
    thread_id: &str,
    command_type: &str,
    accepted_at: &str,
    result_sequence: i64,
    error: Option<&str>,
) -> rusqlite::Result<bool> {
    let status = if error.is_none() {
        "accepted"
    } else {
        "rejected"
    };
    let inserted = transaction
        .prepare_cached(
            "INSERT INTO orchestration_command_receipts (command_id, aggregate_kind, aggregate_id, \
             command_type, accepted_at, result_sequence, status, error) \
             VALUES (?1, 'thread', ?2, ?3, ?4, ?5, ?6, ?7) ON CONFLICT(command_id) DO NOTHING",
        )?
        .execute(params![
            command_id,
            thread_id,
            command_type,
            accepted_at,
            result_sequence,
            status,
            error
        ])?;
    Ok(inserted == 1)
}

/// `replayCommandReceipt`.
fn replay(command: &Command, receipt: &Receipt) -> Outcome {
    if receipt.status == "rejected" {
        let detail = receipt
            .error
            .clone()
            .unwrap_or_else(|| "Previously rejected.".to_owned());
        return Outcome::Failed(Cause {
            name: "OrchestratorCommandPreviouslyRejectedError",
            message: format!(
                "Command {} was previously rejected: {detail}",
                command.command_id
            ),
            cause: None,
        });
    }
    if receipt.thread_id != command.thread_id {
        return Outcome::Failed(Cause {
            name: "OrchestratorCommandIdConflictError",
            message: format!(
                "Command {} was already handled for thread {} and cannot be replayed for {}.",
                command.command_id, receipt.thread_id, command.thread_id
            ),
            cause: None,
        });
    }
    Outcome::Accepted(receipt.result_sequence)
}

/// What `commit` stored.
pub struct Committed {
    pub sequence: i64,
    /// The receipt existed already: the sequence is the first commit's.
    pub replayed: bool,
    /// Each event's sequence and the keys its payload carried as `undefined`, when any.
    pub undefined: Vec<(i64, Vec<&'static str>)>,
}

/// `EventSink.commitCommand`: the plan's events, their thread rows, its effects and an accepted
/// receipt, in the caller's transaction.
pub fn commit(
    transaction: &Transaction<'_>,
    command_id: &str,
    thread_id: &str,
    command_type: &str,
    plan: &Plan,
) -> rusqlite::Result<Committed> {
    let accepted_at = plan
        .events
        .last()
        .map(|event| event.occurred_at.clone())
        .unwrap_or_else(|| iso(Timestamp::now().as_millisecond()));
    if !insert_receipt(
        transaction,
        command_id,
        thread_id,
        command_type,
        &accepted_at,
        0,
        None,
    )? {
        let existing = read_receipt(transaction, command_id)?;
        return Ok(Committed {
            sequence: existing.map_or(0, |receipt| receipt.result_sequence),
            replayed: true,
            undefined: Vec::new(),
        });
    }
    // The side chats it cascades to follow the command's own events, each event named for the
    // command upstream derives for its thread.
    let events: Vec<(&Event, Option<&str>)> = plan
        .events
        .iter()
        .map(|event| (event, None))
        .chain(plan.cascade.iter().flat_map(|cascade| {
            cascade
                .plan
                .events
                .iter()
                .map(|event| (event, Some(cascade.command_id.as_str())))
        }))
        .chain(
            plan.system
                .iter()
                .map(|event| (event, Some(write::SYSTEM_EVENT))),
        )
        .collect();
    let (last, undefined) = append_events(transaction, Some(command_id), &events)?;
    let sequence = match last {
        Some(sequence) => sequence,
        None => records::latest_sequence(transaction, thread_id)?,
    };
    effects::enqueue(transaction, command_id, thread_id, &plan.effects)?;
    for cascade in &plan.cascade {
        effects::enqueue(
            transaction,
            &cascade.command_id,
            &cascade.thread_id,
            &cascade.plan.effects,
        )?;
    }
    transaction
        .prepare_cached(
            "UPDATE orchestration_command_receipts SET result_sequence = ?2 WHERE command_id = ?1",
        )?
        .execute(params![command_id, sequence])?;
    if let Some((types, reason)) = &plan.cancel_unsettled {
        effects::cancel_unsettled(transaction, thread_id, types, reason)?;
    }
    Ok(Committed {
        sequence,
        replayed: false,
        undefined,
    })
}

/// Undefined payload keys by event sequence, which the database notes for live subscriptions.
pub(crate) type Undefined = Vec<(i64, Vec<&'static str>)>;

/// Appends events, writes their thread rows and moves the projection's sequence: `command_id`'s,
/// or with `None` events the server writes of its own (`writeSystemEvents`), under no receipt.
/// Answers the last event's sequence and the keys each payload carried as `undefined`.
pub(crate) fn append_events(
    transaction: &Transaction<'_>,
    command_id: Option<&str>,
    events: &[(&Event, Option<&str>)],
) -> rusqlite::Result<(Option<i64>, Undefined)> {
    let mut domains: Vec<Domain> = events.iter().map(|(event, _)| event.domain()).collect();
    write::normalize(transaction, &mut domains)?;
    let mut last = None;
    let mut undefined = Vec::new();
    for ((event, named_for), domain) in events.iter().zip(&domains) {
        let writer = Writer {
            command_id,
            event_command_id: *named_for,
            provider_session_id: None,
        };
        let sequence = write::append(transaction, domain, writer)?;
        match &event.thread {
            Some(projected) => {
                thread::write(transaction, projected)?;
                if event.kind == "thread.created" {
                    thread::record_fork_runs(transaction, projected)?;
                }
            }
            None => write::apply(transaction, domain, None)?,
        }
        if !event.undefined.is_empty() {
            undefined.push((sequence, event.undefined.clone()));
        }
        last = Some(sequence);
    }
    if let Some(sequence) = last {
        transaction
            .prepare_cached(
                "INSERT INTO orchestration_v2_projection_metadata \
                 (projection_name, schema_version, last_sequence, updated_at) \
                 VALUES ('thread-projections', ?1, ?2, ?3) \
                 ON CONFLICT(projection_name) DO UPDATE SET \
                 schema_version = excluded.schema_version, \
                 last_sequence = excluded.last_sequence, updated_at = excluded.updated_at",
            )?
            .execute(params![
                tern_server_projection::shell::SCHEMA_VERSION,
                sequence,
                iso(Timestamp::now().as_millisecond())
            ])?;
    }
    Ok((last, undefined))
}

/// Why a project's threads were not deleted.
pub enum CascadeRefusal {
    /// A thread holds something own mode does not delete yet.
    NotApplied(String),
    /// `deleteChildThread` failed: its cause.
    Failed(String),
}

/// The project's threads that a delete removes first, archived ones too, newest first: the
/// shell snapshot's order (active, then archived, each by `updated_at` and id), sorted stably by
/// `createdAt`.
pub fn project_threads(
    transaction: &Transaction<'_>,
    project_id: &str,
) -> rusqlite::Result<Vec<String>> {
    transaction
        .prepare_cached(
            "SELECT thread_id FROM orchestration_v2_projection_threads \
             WHERE project_id = ?1 AND deleted_at IS NULL \
             ORDER BY created_at DESC, archived_at IS NOT NULL, updated_at ASC, thread_id ASC",
        )?
        .query_map([project_id], |row| row.get(0))?
        .collect()
}

/// `deleteChildThreads` after its not-empty check: each thread's V1 transcript import, then its
/// `thread.delete` with the command id `<project command id>:delete-thread:<thread id>`, one
/// thread after another as upstream does, in the caller's transaction. A refusal leaves the
/// caller to roll all of it back.
pub fn delete_project_threads(
    transaction: &Transaction<'_>,
    command_id: &str,
    project_id: &str,
    thread_ids: &[String],
) -> rusqlite::Result<Result<(), CascadeRefusal>> {
    for thread_id in thread_ids {
        match super::legacy::import_in(transaction, thread_id)? {
            Ok(()) => {}
            Err(super::legacy::ImportError::NotApplied(what)) => {
                return Ok(Err(CascadeRefusal::NotApplied(
                    super::legacy::ImportError::not_applied(&what),
                )));
            }
            Err(super::legacy::ImportError::Sqlite(error)) => return Err(error),
        }
        let thread = match thread::read(transaction, thread_id)? {
            None => continue,
            Some(Ok(thread)) => thread,
            Some(Err(_)) => {
                return Ok(Err(CascadeRefusal::NotApplied(
                    "a thread whose stored payload Rust cannot write back exactly".to_owned(),
                )));
            }
        };
        if thread.deleted() || thread.text("projectId") != Some(project_id) {
            continue;
        }
        let work = records::read(transaction, thread_id)?;
        let child = format!("{command_id}:delete-thread:{thread_id}");
        let now = Timestamp::now().as_millisecond();
        let plan = match plan_deletion(transaction, &thread, &work, &child, now)? {
            Ok(plan) => plan,
            Err(Refusal::NotApplied(what)) => return Ok(Err(CascadeRefusal::NotApplied(what))),
            Err(Refusal::Dispatch(cause)) => return Ok(Err(CascadeRefusal::Failed(cause))),
            Err(Refusal::Missing) => continue,
            Err(Refusal::Failed { message, .. } | Refusal::Caused { message, .. }) => {
                return Ok(Err(CascadeRefusal::Failed(message)));
            }
        };
        let committed = commit(transaction, &child, thread_id, "thread.delete", &plan)?;
        if !committed.replayed {
            continue;
        }
        let receipt = read_receipt(transaction, &child)?;
        match receipt {
            Some(receipt) if receipt.thread_id != *thread_id => {
                return Ok(Err(CascadeRefusal::Failed(
                    "The thread deletion command ID belongs to a different command.".to_owned(),
                )));
            }
            Some(receipt) if receipt.status == "rejected" => {
                return Ok(Err(CascadeRefusal::Failed(receipt.error.unwrap_or_else(
                    || "Thread deletion was previously rejected.".to_owned(),
                ))));
            }
            Some(_) => {}
            None => {
                return Ok(Err(CascadeRefusal::Failed(
                    "The thread deletion command ID belongs to a different command.".to_owned(),
                )));
            }
        }
    }
    Ok(Ok(()))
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

impl Threads {
    pub fn new(
        db: Arc<Database>,
        legacy: Arc<super::legacy::Legacy>,
        state_dir: PathBuf,
        turns: Arc<Turns>,
        assets: Arc<super::assets::Assets>,
        worktrees: Arc<tern_server_vcs::worktrees::Worktrees>,
    ) -> Arc<Self> {
        let threads = Arc::new(Self {
            db,
            legacy,
            state_dir,
            turns: turns.clone(),
            text_generation: Arc::new(TextGeneration::new(assets.attachments_dir())),
            assets,
            worktrees,
            preparations: launch::Preparations::default(),
            settle_scripts: Default::default(),
            continuations: Default::default(),
            settle_wake: tokio::sync::Notify::new(),
            settling: std::sync::atomic::AtomicBool::new(false),
            sweeping: tokio::sync::Mutex::new(()),
            delegations_followed: std::sync::atomic::AtomicBool::new(false),
        });
        let weak = Arc::downgrade(&threads);
        turns.set_effects_runner(Box::new(move |thread_id| {
            if let Some(threads) = weak.upgrade() {
                threads.run_effects_later(thread_id);
            }
        }));
        let weak = Arc::downgrade(&threads);
        turns.set_continuation_handler(Box::new(move |params, guard| {
            if let Some(threads) = weak.upgrade() {
                threads.offer_continuation(params, guard);
            }
        }));
        let weak = Arc::downgrade(&threads);
        turns.set_command_sender(Box::new(move |input| {
            let weak = weak.clone();
            Box::pin(async move {
                let Some(threads) = weak.upgrade() else {
                    return;
                };
                if let Answer::Exit(Err(error)) = threads.dispatch(&input).await {
                    tracing::warn!(command = %input["commandId"], %error, "a server command was refused");
                }
            })
        }));
        threads
    }

    /// Text generation, which the bridge's Git actions and branch renames reach too
    /// (`textGeneration.run`).
    pub fn text_generation(&self) -> &Arc<TextGeneration> {
        &self.text_generation
    }

    /// `orchestration.dispatchCommand` from a client: the command as the user's
    /// (`withCreationProvenance`), then dispatched.
    pub async fn dispatch_from_client(self: &Arc<Self>, input: &Value) -> Answer {
        let input = with_client_provenance(input);
        if input["type"] == "subagent.start" {
            return self.start_subagent(&input).await;
        }
        if let Some((source, message)) = restart_continuation(&input)
            && let Ok(command) = command::decode(&message)
            && let Kind::Message(sent) = &command.kind
        {
            let sender = (sent.created_by.clone(), sent.creation_source.clone());
            return self.continue_restarted_run(command, sender, &source).await;
        }
        self.dispatch(&input).await
    }

    /// A message that continues a run a restart cut short (`restartContinuationOfRunId`), sent
    /// by a client to retry that run: the continuation the server sends itself
    /// (`continuation::retry_message`), as the client's message. The client's own text gives
    /// way to it. A run that can no longer be continued refuses it.
    async fn continue_restarted_run(
        self: &Arc<Self>,
        mut command: Command,
        (created_by, creation_source): (String, String),
        source: &str,
    ) -> Answer {
        let now = Timestamp::now().as_millisecond();
        let message = self.db.read(|transaction| {
            crate::turns::continuation::retry_message(transaction, &command.thread_id, source, now)
        });
        let refused = match message {
            Ok(Some(message)) => {
                command.kind = Kind::Message(Box::new(intake::Message {
                    created_by,
                    creation_source,
                    ..message
                }));
                return self.dispatch_command(command, None).await;
            }
            Ok(None) => "This run can no longer be continued.".to_owned(),
            Err(error) => error.to_string(),
        };
        let cause = Cause::dispatch(&command, Some(refused));
        Answer::Exit(Err(dispatch_error(
            &command.command_id,
            command.kind_name(),
            &cause.to_json(),
        )))
    }

    /// A command the server sends itself: `{ sequence }`, or the error upstream answers.
    pub async fn dispatch(self: &Arc<Self>, input: &Value) -> Answer {
        self.dispatch_with(input, None).await
    }

    /// A command dispatched for an agent whose modes are `limit` (`DispatchModeLimit`): the
    /// thread it changes and a turn it steers may not run above them.
    pub async fn dispatch_with(
        self: &Arc<Self>,
        input: &Value,
        limit: Option<intake::Limit>,
    ) -> Answer {
        let command = match command::decode(input) {
            Ok(command) => command,
            Err(Refused::NotApplied {
                command_id,
                command_type,
                what,
            }) => {
                return Answer::Exit(Err(not_applied_error(&command_id, &command_type, &what)));
            }
            // Upstream's RPC layer refuses an input its schema does not decode with a defect
            // that spells out the schema; own mode names only the command.
            Err(Refused::Invalid { command_type, .. }) => {
                return Answer::Defect(format!(
                    "The {command_type} command does not match its schema."
                ));
            }
        };
        self.dispatch_command(command, limit).await
    }

    /// Apply an agent's model change only while its validated selection is still current.
    pub async fn configure_model(
        self: &Arc<Self>,
        thread_id: &str,
        command_id: String,
        model_selection: Value,
        expected: Value,
        limit: intake::Limit,
    ) -> Answer {
        let command = Command {
            command_id,
            thread_id: thread_id.to_owned(),
            kind: Kind::ModelSelectionSet {
                model_selection,
                plan: None,
                expected_selection: Some(expected),
            },
        };
        self.dispatch_command(command, Some(limit)).await
    }

    /// An MCP interruption, either of one run or with the desktop's Stop semantics.
    pub async fn interrupt_thread(
        self: &Arc<Self>,
        thread_id: &str,
        command_id: String,
        run_id: Option<String>,
        reason: String,
        stop: bool,
        limit: intake::Limit,
    ) -> Answer {
        let kind = if stop {
            Kind::Stop {
                reason: Some(reason.clone()),
                stop_delegated: false,
                cancels: None,
            }
        } else {
            Kind::InterruptRun { run_id, reason }
        };
        let command = Command {
            command_id,
            thread_id: thread_id.to_owned(),
            kind,
        };
        let result = self
            .dispatch_command(command.clone(), Some(limit.clone()))
            .await;
        if !matches!(&result, Answer::Exit(Ok(value)) if value.get("sequence").is_some()) {
            return result;
        }
        if stop
            && let Kind::Stop { reason, .. } = &command.kind
            && let Err(error) = self
                .stop_delegated_tasks(
                    thread_id,
                    &command.command_id,
                    reason.as_deref(),
                    Some(&limit),
                )
                .await
        {
            tracing::warn!(%error, thread_id, "an agent could not stop the thread's delegates");
            return Answer::Defect("Unable to stop the thread's delegates.".into());
        }
        // A receipt can be replayed after another run starts. Report the run named by
        // the command's own events, even if the effect has already settled it.
        let db = self.db.clone();
        let recorded = tokio::task::spawn_blocking(move || {
            db.read(|transaction| {
                transaction
                    .prepare_cached(
                        "SELECT json_extract(metadata_json, '$.runId') \
                         FROM orchestration_events WHERE command_id = ?1 AND stream_id = ?2 \
                           AND ((event_type = 'run.updated' AND \
                                 (json_extract(payload_json, '$.status') = 'interrupted' OR \
                                  (NOT ?3 AND json_extract(payload_json, '$.status') = 'cancelled'))) \
                             OR (event_type = 'turn-item.updated' AND \
                                 json_extract(payload_json, '$.type') = 'run_interrupt_request' \
                                 AND (NOT ?3 OR json_extract(payload_json, '$.providerTurnId') IS NOT NULL))) \
                         ORDER BY sequence LIMIT 1",
                    )?
                    .query_row(params![command.command_id, command.thread_id, stop], |row| {
                        row.get::<_, String>(0)
                    })
                    .optional()
            })
        })
        .await;
        match recorded {
            Ok(Ok(Some(run_id))) => Answer::Exit(Ok(interrupt_result(
                thread_id,
                Some(&run_id),
                "interrupt_requested",
            ))),
            Ok(Ok(None)) if stop => {
                Answer::Exit(Ok(interrupt_result(thread_id, None, "no_active_run")))
            }
            _ => Answer::Defect("Unable to read the thread's interruption result.".into()),
        }
    }

    /// A decoded command, dispatched as `dispatch_with` dispatches one.
    pub(crate) async fn dispatch_command(
        self: &Arc<Self>,
        command: Command,
        limit: Option<intake::Limit>,
    ) -> Answer {
        if let Kind::SubagentStop {
            run_id,
            subagent_id,
        } = &command.kind
        {
            return self
                .stop_subagent(&command, run_id, subagent_id, limit.as_ref())
                .await;
        }
        // `ThreadMessageIntake`: a message's uploads are claimed for its thread before the
        // command is decided, and released again unless the stored message carries them.
        let mut command = command;
        if let Some(message) = command.message_mut() {
            message.limit = limit.clone();
        }
        let mut claimed_paths = Vec::new();
        if let Kind::Message(message) = &mut command.kind
            && !message.attachments.is_empty()
        {
            match claims::claim(&self.assets, &command.thread_id, &message.attachments).await {
                Ok(claimed) => {
                    if let Some(context) = &mut message.context {
                        crate::composer_context::remap_attachments(
                            context,
                            &message.attachments,
                            &claimed.attachments,
                        );
                    }
                    message.attachments = claimed.attachments;
                    claimed_paths = claimed.paths;
                }
                Err(error) => {
                    return Answer::Exit(Err(dispatch_error(
                        &command.command_id,
                        command.kind_name(),
                        &error.to_json(),
                    )));
                }
            }
        }
        // `ProviderSwitchService.plan`: the adapter classifies a model change before it is
        // decided.
        if let Kind::ModelSelectionSet {
            model_selection,
            plan,
            ..
        } = &mut command.kind
        {
            match self
                .turns
                .plan_selection(&command.thread_id, model_selection)
                .await
            {
                Ok(planned) => *plan = planned,
                Err(error) => {
                    let what = format!("a model change the provider could not plan: {error}");
                    return Answer::Exit(Err(not_applied_error(
                        &command.command_id,
                        command.kind_name(),
                        &what,
                    )));
                }
            }
        }
        // An isolated account change must start fresh before any handoff is prepared.
        let thread_id = command.thread_id.clone();
        let mut account_switch = None;
        if let Some(message) = command.message_mut() {
            match self.turns.prepare_message_switch(&thread_id, message).await {
                Ok(change) => account_switch = change,
                Err(error) => {
                    let cause = Cause::dispatch(&command, Some(error));
                    return Answer::Exit(Err(dispatch_error(
                        &command.command_id,
                        command.kind_name(),
                        &cause.to_json(),
                    )));
                }
            }
        }
        // So does a fork's first message.
        let thread_id = command.thread_id.clone();
        if let Some(message) = command.message_mut() {
            match self
                .turns
                .prepare_fork(&thread_id, message.fresh_context)
                .await
            {
                Ok(prepared) => message.fork = prepared,
                Err(error) => {
                    let cause = Cause::dispatch(&command, Some(error));
                    return Answer::Exit(Err(dispatch_error(
                        &command.command_id,
                        command.kind_name(),
                        &cause.to_json(),
                    )));
                }
            }
        }
        // So does a message to an imported thread, with its transcript.
        let thread_id = command.thread_id.clone();
        if let Some(message) = command.message_mut() {
            match self
                .turns
                .prepare_import(&thread_id, message.fresh_context)
                .await
            {
                Ok(prepared) => message.import = prepared,
                Err(error) => {
                    let cause = Cause::dispatch(&command, Some(error));
                    return Answer::Exit(Err(dispatch_error(
                        &command.command_id,
                        command.kind_name(),
                        &cause.to_json(),
                    )));
                }
            }
        }
        let message_answer = if let Kind::RuntimeRequestRespond {
            request_id,
            decision,
            answers: Some(_),
            ..
        } = &command.kind
            && !matches!(decision.as_deref(), Some("decline" | "cancel"))
        {
            let db = self.db.clone();
            let thread_id = command.thread_id.clone();
            let request_id = request_id.clone();
            let lookup = tokio::task::spawn_blocking(move || {
                db.read(|tx| control::is_message_answer(tx, &thread_id, &request_id))
            })
            .await;
            match lookup {
                Ok(Ok(is_message)) => is_message,
                failed => {
                    let cause = Cause::dispatch(
                        &command,
                        Some(format!("Unable to read the question: {failed:?}")),
                    );
                    return Answer::Exit(Err(dispatch_error(
                        &command.command_id,
                        command.kind_name(),
                        &cause.to_json(),
                    )));
                }
            }
        } else {
            false
        };
        // A steer asks the provider what it can take before it is decided.
        let steer = match &command.kind {
            Kind::RuntimeRequestRespond { .. } if message_answer => {
                Some(self.turns.steer_facts(&command.thread_id, None, None).await)
            }
            Kind::Message(message)
                if message.delivery_intent.is_some() && !message.fresh_context =>
            {
                Some(self.turns.steer_facts(&command.thread_id, None, None).await)
            }
            Kind::Message(message) if !message.fresh_context => match &message.explicit_steer {
                Some((_, target)) => Some(
                    self.turns
                        .steer_facts(&command.thread_id, Some(target), None)
                        .await,
                ),
                None => None,
            },
            Kind::PromoteToSteer {
                queued_run_id,
                target_run_id,
                ..
            } => Some(
                self.turns
                    .steer_facts(&command.thread_id, Some(target_run_id), Some(queued_run_id))
                    .await,
            ),
            _ => None,
        };
        if let Some(steer) = steer {
            let facts = match steer {
                Ok(facts) => facts,
                Err(error) => {
                    let cause = Cause::dispatch(&command, Some(error));
                    return Answer::Exit(Err(dispatch_error(
                        &command.command_id,
                        command.kind_name(),
                        &cause.to_json(),
                    )));
                }
            };
            match &mut command.kind {
                Kind::Message(message) => message.steer = facts,
                Kind::RuntimeRequestRespond { steer, .. } => *steer = facts,
                Kind::PromoteToSteer { facts: slot, .. } => *slot = facts,
                _ => {}
            }
        }
        // `dispatchWithReceiptEffect`: the run-end start can lag behind a new send, so the queue
        // starts first and the send waits behind it.
        if matches!(command.kind, Kind::Message(_)) {
            self.start_queued(
                &command.thread_id,
                super::turns::queue::Options {
                    latest_run_ended: true,
                    ..Default::default()
                },
            )
            .await;
        }
        // Stop reaches only a session that is live.
        let live = if matches!(command.kind, Kind::Stop { .. } | Kind::InterruptRun { .. }) {
            self.turns.live_sessions().await
        } else {
            HashSet::new()
        };
        let this = self.clone();
        let blocking = command.clone();
        let outcome = tokio::task::spawn_blocking(move || {
            this.run_checked(&blocking, &live, limit.as_ref(), account_switch.as_ref())
        })
        .await
        .unwrap_or_else(|error| {
            Err(rusqlite::Error::InvalidParameterName(format!(
                "the command's task ended: {error}"
            )))
        });
        let (id, kind) = (&command.command_id, command.kind_name());
        if !claimed_paths.is_empty() {
            match &outcome {
                Ok(Outcome::Accepted(_)) => {
                    let stored = self.stored_attachments(id);
                    claims::release_unused(&self.assets, &claimed_paths, &stored);
                }
                // A failure that may follow a commit keeps the files, as upstream's does.
                Ok(Outcome::Failed(cause)) if cause.name == "OrchestratorDispatchError" => {}
                _ => claims::release(&claimed_paths),
            }
        }
        Answer::Exit(match outcome {
            Ok(Outcome::Accepted(sequence)) => {
                // What the command ended or released may let the next queued run start.
                let started = match &command.kind {
                    Kind::RuntimeRequestRespond { .. } if message_answer => {
                        Some(super::turns::queue::Options {
                            latest_run_ended: true,
                            ..Default::default()
                        })
                    }
                    Kind::QueueResume { run_id } => Some(super::turns::queue::Options {
                        queued_run_id: run_id.clone(),
                        ..Default::default()
                    }),
                    Kind::Stop { .. }
                    | Kind::InterruptRun { .. }
                    | Kind::QueuedRunCancel { .. } => Some(Default::default()),
                    _ => None,
                };
                if let Some(options) = started {
                    self.start_queued(&command.thread_id, options).await;
                }
                if matches!(command.kind, Kind::Settle { .. }) {
                    self.clean_up_settled(&command.thread_id);
                }
                self.run_effects_later(&command.thread_id);
                if matches!(
                    command.kind,
                    Kind::Delete { .. } | Kind::Archive | Kind::Unarchive
                ) {
                    for side_chat in self.cascaded_threads(&command.command_id) {
                        self.run_effects_later(&side_chat);
                    }
                }
                Ok(json!({ "sequence": sequence }))
            }
            Ok(Outcome::InterruptUnchanged { run_id, status }) => Ok(interrupt_result(
                &command.thread_id,
                run_id.as_deref(),
                &status,
            )),
            Ok(Outcome::Failed(cause)) => Err(dispatch_error(id, kind, &cause.to_json())),
            Ok(Outcome::NotApplied(what)) => Err(not_applied_error(id, kind, &what)),
            Err(error) => {
                tracing::warn!(%error, command = id, "a thread command failed");
                let cause = Cause::dispatch(&command, Some(error.to_string()));
                Err(dispatch_error(id, kind, &cause.to_json()))
            }
        })
    }

    /// The attachments of the messages a command stored, from its events.
    fn stored_attachments(&self, command_id: &str) -> Vec<Value> {
        self.db
            .read::<_, rusqlite::Error>(|connection| {
                connection
                    .prepare_cached(
                        "SELECT payload_json FROM orchestration_events \
                         WHERE command_id = ?1 AND event_type = 'message.updated'",
                    )?
                    .query_map([command_id], |row| row.get::<_, String>(0))?
                    .collect::<rusqlite::Result<Vec<_>>>()
            })
            .unwrap_or_default()
            .iter()
            .filter_map(|payload| serde_json::from_str::<Value>(payload).ok())
            .filter_map(|payload| {
                payload
                    .get("attachments")
                    .and_then(Value::as_array)
                    .cloned()
            })
            .flatten()
            .collect()
    }

    /// Starts the thread's next queued run, if one can start.
    async fn start_queued(&self, thread_id: &str, options: super::turns::queue::Options) {
        let (turns, thread_id) = (self.turns.clone(), thread_id.to_owned());
        let _ = tokio::task::spawn_blocking(move || turns.start_queued(&thread_id, &options)).await;
    }

    fn run(
        &self,
        command: &Command,
        live: &HashSet<String>,
        limit: Option<&intake::Limit>,
    ) -> rusqlite::Result<Outcome> {
        self.run_checked(command, live, limit, None)
    }

    fn run_checked(
        &self,
        command: &Command,
        live: &HashSet<String>,
        limit: Option<&intake::Limit>,
        account_switch: Option<&super::turns::switch::AccountSwitch>,
    ) -> rusqlite::Result<Outcome> {
        if let Err(outcome) = self.ensure_command_transcripts(command) {
            return Ok(outcome);
        }
        self.db.write(|transaction| {
            if let Some(change) = account_switch
                && !change.still_selected(transaction, &command.thread_id, self.turns.as_ref())?
                && read_receipt(transaction, &command.command_id)?.is_none()
            {
                return Ok(Outcome::Failed(Cause::dispatch(
                    command,
                    Some(change.changed().into()),
                )));
            }
            self.run_in_transaction(transaction, command, live, limit)
        })
    }

    fn ensure_command_transcripts(&self, command: &Command) -> Result<(), Outcome> {
        // `ensureCommandTranscripts`: a command imports the thread's V1 transcript first, but for
        // the read-state commands, which never touch messages.
        if !matches!(command.kind, Kind::Visit { .. } | Kind::MarkUnread) {
            // A fork reads its source; the thread it makes is new.
            let existing = match &command.kind {
                Kind::Fork(fork) => &fork.source_thread_id,
                _ => &command.thread_id,
            };
            match self.legacy.ensure(existing) {
                Ok(()) => {}
                Err(super::legacy::ImportError::NotApplied(what)) => {
                    return Err(Outcome::NotApplied(
                        super::legacy::ImportError::not_applied(&what),
                    ));
                }
                Err(error) => {
                    let mut cause = Cause::dispatch(command, None);
                    cause.cause = Some(error.cause(&command.thread_id));
                    return Err(Outcome::Failed(cause));
                }
            }
        }
        Ok(())
    }

    fn run_in_transaction(
        &self,
        transaction: &Transaction<'_>,
        command: &Command,
        live: &HashSet<String>,
        limit: Option<&intake::Limit>,
    ) -> rusqlite::Result<Outcome> {
        {
            if let Some(receipt) = read_receipt(transaction, &command.command_id)? {
                return Ok(replay(command, &receipt));
            }
            // Rechecked under the lock: the user may have raised the thread's modes since the
            // caller checked them. Nothing is recorded for a refused command.
            if let Some(limit) = limit
                && let Some(Ok(thread)) = thread::read(transaction, &command.thread_id)?
                && let Some(Refusal::Caused {
                    name,
                    message,
                    cause,
                }) = limit.refusal(
                    &command.thread_id,
                    thread.text("runtimeMode").unwrap_or_default(),
                    thread.text("interactionMode").unwrap_or_default(),
                )
            {
                return Ok(Outcome::Failed(Cause {
                    name,
                    message,
                    cause: Some(cause),
                }));
            }
            let now = Timestamp::now().as_millisecond();
            let decided = match &command.kind {
                Kind::Create(create) => {
                    intake::create(transaction, &command.thread_id, create, now)?
                }
                Kind::Message(message) => intake::message(
                    transaction,
                    &command.thread_id,
                    &command.command_id,
                    message,
                    self.turns.as_ref(),
                    now,
                )?,
                Kind::RuntimeRequestRespond {
                    request_id,
                    decision,
                    answers,
                    steer,
                } => control::respond(
                    transaction,
                    control::Response {
                        command,
                        request_id,
                        decision: decision.as_deref(),
                        answers: answers.as_ref(),
                        steer: steer.as_ref(),
                        providers: self.turns.as_ref(),
                        limit,
                        now,
                    },
                )?,
                Kind::Stop {
                    reason,
                    stop_delegated,
                    cancels,
                } => {
                    let decided = control::stop(
                        transaction,
                        command,
                        reason.as_deref(),
                        *stop_delegated,
                        live,
                        now,
                    )?;
                    match (decided, cancels) {
                        (Ok(mut plan), Some((parent, task))) => {
                            plan.system.extend(delegation::commands::cancel_marker(
                                transaction,
                                parent,
                                task,
                                &command.thread_id,
                                &iso(now),
                            )?);
                            Ok(plan)
                        }
                        (decided, _) => decided,
                    }
                }
                Kind::InterruptRun { run_id, reason } => match control::interrupt_run(
                    transaction,
                    command,
                    run_id.as_deref(),
                    reason,
                    live,
                    now,
                )? {
                    control::Interrupt::Decided(Err(Refusal::Failed { name, message })) => {
                        return Ok(Outcome::Failed(Cause {
                            name,
                            message,
                            cause: None,
                        }));
                    }
                    control::Interrupt::Decided(decided) => decided,
                    control::Interrupt::Unchanged { run_id, status } => {
                        return Ok(Outcome::InterruptUnchanged { run_id, status });
                    }
                },
                // Its owning provider confirmed the outcome before recording the receipt.
                Kind::SubagentStop { .. } => Ok(Plan::default()),
                Kind::QueueResume { run_id } => {
                    control::queue_resume(transaction, command, run_id.as_deref(), now)?
                }
                Kind::QueuedRunCancel { run_id } => {
                    control::queued_cancel(transaction, command, run_id, now)?
                }
                Kind::PromoteToSteer {
                    queued_run_id,
                    target_run_id,
                    facts,
                } => super::turns::steer::promote(
                    transaction,
                    &command.command_id,
                    &command.thread_id,
                    queued_run_id,
                    target_run_id,
                    facts.as_ref(),
                    jiff::Timestamp::now().as_millisecond().max(now),
                )?,
                Kind::QueuedRunEdit {
                    run_id,
                    text,
                    context,
                } => {
                    control::queued_edit(transaction, command, run_id, text, context.as_ref(), now)?
                }
                Kind::CheckpointRollback {
                    restore_files,
                    scope_id,
                    checkpoint_id,
                } => super::turns::rollback::dispatch(
                    transaction,
                    &command.command_id,
                    &command.thread_id,
                    *restore_files,
                    scope_id,
                    checkpoint_id,
                    now,
                )?,
                Kind::Fork(fork) => super::turns::fork::dispatch(
                    transaction,
                    &command.command_id,
                    &command.thread_id,
                    fork,
                    now,
                )?,
                Kind::BackgroundWorkSettle { .. }
                | Kind::DeliveryFail { .. }
                | Kind::RollbackFail { .. } => internal(transaction, command, live, now)?,
                Kind::AutoSettle {
                    snapshot_at,
                    settled_at,
                } => settlement::decide_auto_settle(
                    transaction,
                    command,
                    snapshot_at,
                    settled_at.as_deref(),
                    now,
                )?,
                Kind::PullRequestWatch(_)
                | Kind::PullRequestWatchSync(_)
                | Kind::PullRequestWatchChecksReopen
                | Kind::PullRequestLinkSync(_) => {
                    let Some(decided) =
                        watches::decide(transaction, command, self.turns.as_ref(), now)
                    else {
                        return Ok(Outcome::Failed(Cause::dispatch(
                            command,
                            Some("No decision is available for this watch command.".to_owned()),
                        )));
                    };
                    decided?
                }
                _ => decide::decide(transaction, command, now)?,
            };
            let refused = match decided {
                Ok(plan) => {
                    if plan.events.is_empty() && plan.effects.is_empty() {
                        // A visit that changes nothing, or a delete of a used thread with
                        // `onlyIfUnused`: the receipt still records the command.
                        let sequence = records::latest_sequence(transaction, &command.thread_id)?;
                        let inserted = insert_receipt(
                            transaction,
                            &command.command_id,
                            &command.thread_id,
                            command.kind_name(),
                            &iso(now),
                            sequence,
                            None,
                        )?;
                        if !inserted {
                            let receipt = read_receipt(transaction, &command.command_id)?;
                            return Ok(match receipt {
                                Some(receipt) => replay(command, &receipt),
                                None => Outcome::Failed(Cause::dispatch(
                                    command,
                                    Some(
                                        "Conflicting receipt is not a thread command receipt."
                                            .into(),
                                    ),
                                )),
                            });
                        }
                        return Ok(Outcome::Accepted(sequence));
                    }
                    let committed = commit(
                        transaction,
                        &command.command_id,
                        &command.thread_id,
                        command.kind_name(),
                        &plan,
                    )?;
                    for (sequence, keys) in committed.undefined {
                        self.db.note_undefined(sequence, keys);
                    }
                    return Ok(Outcome::Accepted(committed.sequence));
                }
                Err(Refusal::NotApplied(what)) => return Ok(Outcome::NotApplied(what)),
                Err(Refusal::Dispatch(cause)) => Cause::dispatch(command, Some(cause)),
                // `dispatchMessage` loads the thread before it decides, so a message to a
                // missing thread fails with no receipt.
                Err(Refusal::Missing) if matches!(command.kind, Kind::Message(_)) => {
                    return Ok(Outcome::Failed(Cause::missing(&command.thread_id)));
                }
                Err(Refusal::Missing) => Cause::missing(&command.thread_id),
                Err(Refusal::Failed { name, message }) => Cause {
                    name,
                    message,
                    cause: None,
                },
                Err(Refusal::Caused {
                    name,
                    message,
                    cause,
                }) => Cause {
                    name,
                    message,
                    cause: Some(cause),
                },
            };
            // `commitRejectedCommand`, with the error's own message.
            let sequence = records::latest_sequence(transaction, &command.thread_id)?;
            let inserted = insert_receipt(
                transaction,
                &command.command_id,
                &command.thread_id,
                command.kind_name(),
                &iso(Timestamp::now().as_millisecond()),
                sequence,
                Some(&refused.message),
            )?;
            if !inserted && let Some(receipt) = read_receipt(transaction, &command.command_id)? {
                return Ok(replay(command, &receipt));
            }
            Ok(Outcome::Failed(refused))
        }
    }

    /// Commits a command the server sends itself, an effect's follow-up, as a client's commits.
    pub fn dispatch_internal(&self, command: &Command) {
        // Settling background work leaves what a live session still runs.
        let live = match (&command.kind, tokio::runtime::Handle::try_current()) {
            (Kind::BackgroundWorkSettle { .. }, Ok(runtime)) => {
                runtime.block_on(self.turns.live_sessions())
            }
            _ => HashSet::new(),
        };
        match self.run(command, &live, None) {
            Ok(Outcome::Accepted(_)) => {}
            Ok(outcome) => {
                tracing::warn!(
                    command = command.command_id,
                    ?outcome,
                    "a server command was refused"
                );
            }
            Err(error) => {
                tracing::warn!(command = command.command_id, %error, "a server command failed");
            }
        }
    }

    /// The side chats whose effects the command queued as it took them with it
    /// (`<command id>:side-chat:<thread id>`).
    fn cascaded_threads(&self, command_id: &str) -> Vec<String> {
        let prefix = format!("{command_id}:side-chat:");
        let read = self.db.read(|transaction| {
            transaction
                .prepare_cached(
                    "SELECT DISTINCT thread_id FROM orchestration_v2_effect_outbox \
                     WHERE substr(command_id, 1, length(?1)) = ?1 AND status = 'pending'",
                )?
                .query_map([&prefix], |row| row.get(0))?
                .collect::<rusqlite::Result<Vec<String>>>()
        });
        read.unwrap_or_else(|error| {
            tracing::warn!(%error, command = command_id, "the side chats' effects were not found");
            Vec::new()
        })
    }

    /// Runs the thread's pending effects off the async threads, as upstream's effect worker
    /// claims them after a commit.
    pub fn run_effects_later(self: &Arc<Self>, thread_id: &str) {
        let this = self.clone();
        let thread_id = thread_id.to_owned();
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        runtime.spawn_blocking(move || {
            if let Err(error) = this.run_effects(&thread_id) {
                tracing::warn!(%error, thread = thread_id, "an effect failed");
            }
        });
    }

    /// Runs the thread's pending effects now, one at a time in the order they were queued.
    pub fn run_effects(self: &Arc<Self>, thread_id: &str) -> rusqlite::Result<()> {
        let continued = effects::run(
            &self.db,
            &self.state_dir,
            thread_id,
            &self.turns,
            &|command| {
                self.dispatch_internal(command);
            },
            &|job| self.generate_title(job),
            &|command_id, reason| {
                tokio::runtime::Handle::current()
                    .block_on(self.stop_delegated_tasks(thread_id, command_id, reason, None))
            },
        )?;
        if continued
            && crate::turns::ids::is_delegated_task_thread(thread_id)
            && let Err(error) =
                tokio::runtime::Handle::current().block_on(self.sync_delegated_child(thread_id))
        {
            tracing::warn!(%error, thread_id, "could not finalize a delegated task after restart");
        }
        Ok(())
    }

    pub fn worktrees(&self) -> &tern_server_vcs::worktrees::Worktrees {
        &self.worktrees
    }

    pub fn db(&self) -> &Arc<Database> {
        &self.db
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_clients_restart_continuation_decodes_as_a_message_that_continues_its_run() {
        let input = with_client_provenance(&json!({
            "type": "message.dispatch",
            "commandId": "c",
            "threadId": "t",
            "messageId": "message:restart-continuation:r1",
            "text": "Continue where you left off.",
            "attachments": [],
            "createdBy": "user",
            "creationSource": "web",
            "dispatchMode": { "type": "start_immediately" },
            "restartContinuationOfRunId": "r1",
            "notification": { "source": { "kind": "system" }, "outcome": "updated", "summary": "s", "detail": "d" },
        }));
        // Own mode refuses fields it does not apply, so the two must not reach the decoder.
        assert!(command::decode(&input).is_err());
        let (source, message) = restart_continuation(&input).unwrap();
        assert_eq!(source, "r1");
        assert!(matches!(
            command::decode(&message).unwrap().kind,
            Kind::Message(_)
        ));
        // Other messages go on as they are.
        let mut plain = input.clone();
        plain
            .as_object_mut()
            .unwrap()
            .remove("restartContinuationOfRunId");
        assert!(restart_continuation(&plain).is_none());
    }

    #[test]
    fn the_answer_names_the_last_message_that_is_not_generic() {
        let command = command::decode(&json!({
            "type": "thread.pin",
            "commandId": "c",
            "threadId": "t",
        }))
        .unwrap();
        let cause = Cause::dispatch(&command, Some("Thread t is archived.".into()));
        let error = dispatch_error("c", "thread.pin", &cause.to_json());
        assert_eq!(error["message"], "Thread t is archived.");
        assert_eq!(error["detail"], "Thread t is archived.");
        let missing = dispatch_error("c", "thread.pin", &Cause::missing("t").to_json());
        assert_eq!(
            missing["detail"],
            "No orchestration projection exists for thread t."
        );
    }
}
