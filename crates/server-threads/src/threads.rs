//! `orchestration.dispatchCommand` in own mode: the thread commands tern sends, written as
//! upstream writes them (`docs/server-orchestration.md`, "Thread commands in own mode").
//!
//! Ported from `ws.ts` (the handler and its error answer), `Orchestrator.ts`
//! (`dispatchWithReceiptEffect`, `replayCommandReceipt`), `EventSink.ts` (`commitCommand`,
//! `commitRejectedCommand`), `ProjectionStore.ts` (`apply` for thread events) and
//! `EffectOutbox.ts` (`enqueue`, `cancelUnsettled`). A command's events, its thread row, its
//! effects and its receipt commit in one transaction; a refused command leaves a rejected
//! receipt, so a retry with the same id gets the first answer. The effects then run in Rust
//! (`effects`), as upstream's effect worker runs them. What a receipt answers again, the error a
//! refusal becomes and what an accepted command starts are `tern-server-threads-model`'s
//! `threads::dispatch`.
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
pub mod project_folder;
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
use super::unwind::{caught, unfinished};

pub use self::decide::plan_deletion;
pub use self::records::waits_for_background_work;
use tern_server_threads_model::threads::dispatch::{
    self, Cause, Claims, Outcome, QueueStart, Receipt, SteerAsk, dispatch_error, not_applied_error,
    replay,
};
pub use tern_server_threads_model::threads::dispatch::{CascadeRefusal, with_client_provenance};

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
            stopped_run_id,
        } => control::background_settle(
            transaction,
            command,
            provider_thread_id,
            provider_turn_id,
            stopped_run_id.as_deref(),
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

pub use tern_server_wire::Answer;

/// The error a thread's modes above the caller's make, read in the caller's transaction: the user
/// may have raised them since the caller checked them.
fn above_limit(
    transaction: &Transaction<'_>,
    thread_id: &str,
    limit: Option<&intake::Limit>,
) -> rusqlite::Result<Option<Cause>> {
    let Some(limit) = limit else {
        return Ok(None);
    };
    Ok(match thread::read(transaction, thread_id)? {
        Some(Ok(thread)) => dispatch::above_limit(limit, thread_id, &thread),
        _ => None,
    })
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
    let (last, undefined) = append_events(transaction, Some(command_id), &plan.written())?;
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
        if !dispatch::deletes_child(&thread, project_id) {
            continue;
        }
        let work = records::read(transaction, thread_id)?;
        let child = dispatch::child_deletion(command_id, thread_id);
        let now = Timestamp::now().as_millisecond();
        let plan = match plan_deletion(transaction, &thread, &work, &child, now)? {
            Ok(plan) => plan,
            Err(refusal) => match dispatch::child_refused(refusal) {
                Some(refusal) => return Ok(Err(refusal)),
                None => continue,
            },
        };
        let committed = commit(transaction, &child, thread_id, "thread.delete", &plan)?;
        if !committed.replayed {
            continue;
        }
        let receipt = read_receipt(transaction, &child)?;
        if let Err(refusal) = dispatch::child_replayed(receipt, thread_id) {
            return Ok(Err(refusal));
        }
    }
    Ok(Ok(()))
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
        turns.set_scratch_location(
            threads.state_dir.clone(),
            threads.home().map(std::path::Path::to_path_buf),
        );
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
        if let Some((source, message)) = dispatch::restart_continuation(&input)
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
        command.failed(refused)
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
        let answer = match &recorded {
            Ok(Ok(run_id)) => dispatch::interrupted(thread_id, stop, run_id.as_deref()),
            _ => None,
        };
        answer.map_or_else(
            || Answer::Defect("Unable to read the thread's interruption result.".into()),
            |answer| Answer::Exit(Ok(answer)),
        )
    }

    /// A decoded command, dispatched as `dispatch_with` dispatches one. One that panics answers
    /// that it failed: a client waits for its answer.
    pub(crate) async fn dispatch_command(
        self: &Arc<Self>,
        command: Command,
        limit: Option<intake::Limit>,
    ) -> Answer {
        let (command_id, kind) = (command.command_id.clone(), command.kind_name());
        caught(self.carry_out(command, limit))
            .await
            .unwrap_or_else(|panicked| {
                Answer::Exit(Err(dispatch::failed_error(
                    &command_id,
                    kind,
                    panicked.to_string(),
                )))
            })
    }

    async fn carry_out(self: &Arc<Self>, command: Command, limit: Option<intake::Limit>) -> Answer {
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
                    return command.failed(error);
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
                    return command.failed(error);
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
                    return command.failed(error);
                }
            }
        }
        let message_answer = if let Kind::RuntimeRequestRespond {
            request_id,
            decision,
            answers,
            ..
        } = &command.kind
            && dispatch::may_answer_as_message(decision.as_deref(), answers.is_some())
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
                Ok(Err(error)) => {
                    return command.failed(format!("Unable to read the question: {error}"));
                }
                Err(ended) => return command.failed(unfinished(ended)),
            }
        } else {
            false
        };
        // A steer asks the provider what it can take before it is decided.
        let steer = match &command.kind {
            Kind::RuntimeRequestRespond { .. } if message_answer => Some(SteerAsk::default()),
            Kind::Message(message) => dispatch::message_steer(
                message.delivery_intent.is_some(),
                message.fresh_context,
                message
                    .explicit_steer
                    .as_ref()
                    .map(|(_, target)| target.as_str()),
            ),
            Kind::PromoteToSteer {
                queued_run_id,
                target_run_id,
                ..
            } => Some(SteerAsk {
                target: Some(target_run_id),
                queued: Some(queued_run_id),
            }),
            _ => None,
        };
        if let Some(SteerAsk { target, queued }) = steer {
            let facts = match self
                .turns
                .steer_facts(&command.thread_id, target, queued)
                .await
            {
                Ok(facts) => facts,
                Err(error) => return command.failed(error),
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
            self.start_queued(&command.thread_id, QueueStart::RunEnded)
                .await;
        }
        // Stop reaches only a session that is live.
        let live = if dispatch::reads_live_sessions(command.kind_name()) {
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
        .unwrap_or_else(|ended| Err(rusqlite::Error::InvalidParameterName(unfinished(ended))));
        let (id, kind) = (&command.command_id, command.kind_name());
        if !claimed_paths.is_empty() {
            match dispatch::claims(outcome.as_ref().ok()) {
                Claims::ReleaseUnused => {
                    let stored = self.stored_attachments(id);
                    claims::release_unused(&self.assets, &claimed_paths, &stored);
                }
                Claims::Keep => {}
                Claims::Release => claims::release(&claimed_paths),
            }
        }
        Answer::Exit(match outcome {
            Ok(Outcome::Accepted(sequence)) => {
                let started_run = match &command.kind {
                    Kind::QueueResume { run_id } => run_id.as_deref(),
                    _ => None,
                };
                let next = dispatch::follow_up(kind, started_run, message_answer);
                if let Some(start) = next.queue {
                    self.start_queued(&command.thread_id, start).await;
                }
                if next.settled {
                    self.clean_up_settled(&command.thread_id);
                }
                self.run_effects_later(&command.thread_id);
                if next.side_chats {
                    for side_chat in self.cascaded_threads(id) {
                        self.run_effects_later(&side_chat);
                    }
                }
                Ok(json!({ "sequence": sequence }))
            }
            Ok(Outcome::InterruptUnchanged { run_id, status }) => Ok(dispatch::interrupt_result(
                &command.thread_id,
                run_id.as_deref(),
                &status,
            )),
            Ok(Outcome::Failed(cause)) => Err(dispatch_error(id, kind, &cause.to_json())),
            Ok(Outcome::NotApplied(what)) => Err(not_applied_error(id, kind, &what)),
            Err(error) => {
                tracing::warn!(%error, command = id, "a thread command failed");
                Err(dispatch::failed_error(id, kind, error.to_string()))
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
    async fn start_queued(&self, thread_id: &str, start: QueueStart) {
        let options = match start {
            QueueStart::RunEnded => super::turns::queue::Options {
                latest_run_ended: true,
                ..Default::default()
            },
            QueueStart::Next(queued_run_id) => super::turns::queue::Options {
                queued_run_id,
                ..Default::default()
            },
        };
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
                && !super::turns::switch::still_selected(
                    change,
                    transaction,
                    &command.thread_id,
                    self.turns.as_ref(),
                )?
                && read_receipt(transaction, &command.command_id)?.is_none()
            {
                return Ok(Outcome::Failed(
                    command.cause(Some(change.changed().into())),
                ));
            }
            self.run_in_transaction(transaction, command, live, limit)
        })
    }

    fn ensure_command_transcripts(&self, command: &Command) -> Result<(), Outcome> {
        // `ensureCommandTranscripts`: a command imports the thread's V1 transcript first, but for
        // the read-state commands, which never touch messages.
        if dispatch::imports_transcript(command.kind_name()) {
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
                    return Err(Outcome::Failed(Cause::dispatch(
                        &command.command_id,
                        command.kind_name(),
                        Some(error.cause(&command.thread_id)),
                    )));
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
                return Ok(replay(command.named(), &receipt).into());
            }
            // Rechecked under the lock: the user may have raised the thread's modes since the
            // caller checked them. Nothing is recorded for a refused command.
            if let Some(cause) = above_limit(transaction, &command.thread_id, limit)? {
                return Ok(Outcome::Failed(cause));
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
                        return Ok(Outcome::Failed(command.cause(Some(
                            "No decision is available for this watch command.".to_owned(),
                        ))));
                    };
                    decided?
                }
                _ => decide::decide(transaction, command, now)?,
            };
            let refused = match decided {
                Ok(plan) => {
                    if plan.changes_nothing() {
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
                                Some(receipt) => replay(command.named(), &receipt).into(),
                                None => Outcome::Failed(command.cause(Some(
                                    "Conflicting receipt is not a thread command receipt.".into(),
                                ))),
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
                Err(refusal) => match dispatch::refused(command.named(), refusal) {
                    dispatch::Refused::NotApplied(what) => return Ok(Outcome::NotApplied(what)),
                    dispatch::Refused::Unrecorded(cause) => return Ok(Outcome::Failed(cause)),
                    dispatch::Refused::Recorded(cause) => cause,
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
                return Ok(replay(command.named(), &receipt).into());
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
        let prefix = dispatch::side_chat_prefix(command_id);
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
            && let Err(error) = tokio::runtime::Handle::current()
                .block_on(caught(self.sync_delegated_child(thread_id)))
                .unwrap_or_else(|panicked| Err(panicked.to_string()))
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

    /// `userdata`, where the database lives.
    pub fn state_dir(&self) -> &std::path::Path {
        &self.state_dir
    }

    /// The settings as they are now.
    pub fn settings(&self) -> Value {
        self.turns.settings()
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
        let (source, message) = dispatch::restart_continuation(&input).unwrap();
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
        assert!(dispatch::restart_continuation(&plain).is_none());
    }
}
