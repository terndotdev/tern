//! `ProviderTurnStartService.start` for a run own mode starts: a user's message on an idle
//! thread. It opens the thread's provider session when none is live and records it
//! (`provider-session.attached`), loads the provider thread (`ensureThread` the first time,
//! `resumeThread` once the session lost it), writes the running transition in one transaction
//! guarded by the run still starting, starts ingesting the session's events, then starts the turn.
//! The effect succeeds once the adapter accepted the turn. What it decides from what it reads is
//! `tern_server_threads_model`'s `turns::start`.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use jiff::Timestamp;
use rusqlite::{OptionalExtension, Transaction};
use serde_json::{Map, Value, json};

use super::batch::Batch;
use super::broken;
use super::ids;
use super::run::{self, Run};
use super::schemas;
use super::write::{self, Domain, Writer};
use super::{Session, Turns};
use crate::threads::thread::{self, iso};
use crate::unwind::{Panicked, blocking, caught, caught_blocking};
use tern_server_provider::failure::{
    ProviderFailureInput, make_provider_failure, terminal_failure,
};
use tern_server_provider::{AdapterError, Operation};
use tern_server_threads_model::turns::handoff::OwnHistory;
use tern_server_threads_model::turns::start::{
    Command, CommandTarget, FailureOf, Load, McpFacts, PendingContext, PromptFacts,
    RESUME_UNSUPPORTED, ResumeFailure, Running, RunningEvents, RunningFacts, Settle, SettleFacts,
    SideChat, TurnFacts, TurnOperation, Usage, abandons_conversation, attached, baseline_ordinal,
    budget_text, carry_missed, command_settle, compacts_empty_thread, compacts_without_history,
    described_failure, empty_compaction, ensure_input, failed_start_terminal, forked_thread,
    handoff_usage, is_current, latest_measured, load, load_key, manual_resume, may_answer_itself,
    open_input, opens_fresh_session, prompt, prompt_command_settle, recovers_resume_failure,
    resume_input, resume_unsupported, resume_unsupported_settle, retired_side_chat, running,
    running_events, runtime_policy, sent_by_person, session_driver, settle_events, side_chat,
    side_chat_context, side_chat_delivered, start_failure, startable, turn_input, turn_operation,
    waits_in_background, windowed_usage,
};

pub(super) use tern_server_threads_model::turns::start::with_sender_note;

/// What the start reads of a starting run.
pub(super) struct Context {
    pub thread: Map<String, Value>,
    pub run: Map<String, Value>,
    pub attempt: Map<String, Value>,
    pub root_node: Map<String, Value>,
    /// The stored provider thread, decoded with its defaults.
    pub provider_thread: Map<String, Value>,
    pub scope_id: String,
    /// The run's checkpoint scope, whose baseline the turn waits for.
    pub scope: Map<String, Value>,
    pub cwd: String,
    pub message: Map<String, Value>,
    pub provider_turn_ordinal: i64,
    /// The note of background work a restart cut that the turn carries, or empty.
    pub restart_note: String,
    /// A Resume (`manualContinuationOfRunId`) the provider takes as its own native resume.
    pub resume: bool,
    /// The message of the run a Resume goes back to, which a steering restart never delivered:
    /// the provider gets it in place of the Resume's empty one.
    pub provider_message: Option<Map<String, Value>>,
}

pub(super) fn payload(
    transaction: &Transaction<'_>,
    table: &str,
    key: &str,
    id: &str,
) -> rusqlite::Result<Option<Map<String, Value>>> {
    let stored: Option<String> = transaction
        .prepare_cached(&format!(
            "SELECT payload_json FROM orchestration_v2_projection_{table} WHERE {key} = ?1"
        ))?
        .query_row([id], |row| row.get(0))
        .optional()?;
    Ok(stored.and_then(|stored| serde_json::from_str(&stored).ok()))
}

fn text<'a>(payload: &'a Map<String, Value>, key: &str) -> &'a str {
    payload.get(key).and_then(Value::as_str).unwrap_or_default()
}

/// What a run still starting is settled from, which is less than its start reads: a run whose
/// start could not be read must still settle.
struct Records {
    run: Map<String, Value>,
    attempt: Map<String, Value>,
    root_node: Map<String, Value>,
    /// The stored provider thread, decoded with its defaults.
    provider_thread: Map<String, Value>,
}

fn records(
    transaction: &Transaction<'_>,
    thread_id: &str,
    run_id: &str,
) -> rusqlite::Result<Option<Records>> {
    let Some(run) = payload(transaction, "runs", "run_id", run_id)? else {
        return Ok(None);
    };
    if !startable(&run, thread_id) {
        return Ok(None);
    }
    let Some(attempt) = payload(
        transaction,
        "run_attempts",
        "attempt_id",
        text(&run, "activeAttemptId"),
    )?
    else {
        return Ok(None);
    };
    let Some(root_node) = payload(transaction, "nodes", "node_id", text(&run, "rootNodeId"))?
    else {
        return Ok(None);
    };
    let Some(provider_thread) = payload(
        transaction,
        "provider_threads",
        "provider_thread_id",
        text(&run, "providerThreadId"),
    )?
    else {
        return Ok(None);
    };
    let provider_thread = schemas::provider_thread(&provider_thread).unwrap_or(provider_thread);
    Ok(Some(Records {
        run,
        attempt,
        root_node,
        provider_thread,
    }))
}

/// The run's records, when it is still starting.
fn read(
    transaction: &Transaction<'_>,
    thread_id: &str,
    run_id: &str,
) -> rusqlite::Result<Option<Context>> {
    let Some(Records {
        run,
        attempt,
        root_node,
        provider_thread,
    }) = records(transaction, thread_id, run_id)?
    else {
        return Ok(None);
    };
    let Some(Ok(thread)) = thread::read(transaction, thread_id)? else {
        return Ok(None);
    };
    let scope_id = text(&root_node, "checkpointScopeId").to_owned();
    let Some(scope) = payload(transaction, "checkpoint_scopes", "scope_id", &scope_id)? else {
        return Ok(None);
    };
    let Some(message) = payload(
        transaction,
        "messages",
        "message_id",
        text(&run, "userMessageId"),
    )?
    else {
        return Ok(None);
    };
    let provider_turn_ordinal: i64 = transaction
        .prepare_cached(
            "SELECT COALESCE(MAX(ordinal), 0) + 1 FROM orchestration_v2_projection_provider_turns \
             WHERE provider_thread_id = ?1",
        )?
        .query_row([text(&run, "providerThreadId")], |row| row.get(0))?;
    let restart_note = restart_note_for_turn(transaction, thread_id, &run)?;
    let manual = manual_resume(&run, &attempt);
    let provider_message = match manual {
        true => match super::manual::unsent_source(transaction, thread_id, &run)? {
            Some(source) => payload(
                transaction,
                "messages",
                "message_id",
                text(&source, "userMessageId"),
            )?,
            None => None,
        },
        false => None,
    };
    Ok(Some(Context {
        restart_note,
        resume: manual && provider_message.is_none(),
        provider_message,
        thread: thread.0,
        cwd: text(&scope, "cwd").to_owned(),
        run,
        attempt,
        root_node,
        provider_thread,
        scope_id,
        scope,
        message,
        provider_turn_ordinal,
    }))
}

/// `nativeThreadHasTurns`: whether an earlier run's input already reached this native thread. A run
/// whose turn never started has no provider turn: its provider may never have made the
/// conversation, so there is none to resume.
fn native_thread_has_turns(
    transaction: &Transaction<'_>,
    provider_thread_id: &str,
    native_thread_id: Option<&str>,
) -> rusqlite::Result<bool> {
    let Some(native) = native_thread_id else {
        return Ok(false);
    };
    transaction
        .prepare_cached(
            "SELECT EXISTS (SELECT 1 FROM orchestration_v2_projection_run_attempts AS attempt \
             WHERE json_extract(attempt.payload_json, '$.providerThreadId') = ?1 \
               AND json_extract(attempt.payload_json, '$.nativeThreadId') = ?2 \
               AND attempt.status IN ('completed', 'interrupted', 'failed') \
               AND EXISTS (SELECT 1 FROM orchestration_v2_projection_provider_turns AS turn \
                 WHERE turn.run_attempt_id = attempt.attempt_id \
                   AND json_extract(turn.payload_json, '$.promptDropped') IS NOT 1))",
        )?
        .query_row([provider_thread_id, native], |row| row.get(0))
}

/// Whether the run is current: in `status` with this attempt (`writeIfRunCurrent`).
pub(super) fn run_current(
    transaction: &Transaction<'_>,
    thread_id: &str,
    run_id: &str,
    attempt_id: &str,
    status: &str,
) -> rusqlite::Result<bool> {
    let current: Option<(String, Option<String>)> = transaction
        .prepare_cached(
            "SELECT status, json_extract(payload_json, '$.activeAttemptId') \
             FROM orchestration_v2_projection_runs WHERE run_id = ?1 AND thread_id = ?2 LIMIT 1",
        )?
        .query_row([run_id, thread_id], |row| Ok((row.get(0)?, row.get(1)?)))
        .optional()?;
    let current = current
        .as_ref()
        .map(|(stored, attempt)| (stored.as_str(), attempt.as_deref()));
    Ok(is_current(current, status, attempt_id))
}

/// Writes `events` as one write: positions, rows, then the touches and projected sequence.
pub(super) fn write_events(
    transaction: &Transaction<'_>,
    batch: &mut Batch,
    events: &mut [Domain],
    writers: &[Writer<'_>],
) -> rusqlite::Result<()> {
    write::normalize(transaction, events)?;
    for (event, writer) in events.iter().zip(writers) {
        let sequence = write::store(transaction, event, *writer, Some(&mut batch.touches))?;
        batch.projected = Some(sequence);
    }
    Ok(())
}

/// `RuntimePolicyV2.resolve`'s `workspace`: the tracked folders the thread reaches, which
/// upstream announces to the agent and grants it when they lie outside its folder; `None` when
/// there are none or they cannot be read.
pub(super) async fn runtime_workspace(
    checkpoints: &Arc<crate::vcs::checkpoints::Checkpoints>,
    stores: &Value,
) -> Option<Value> {
    let thread = crate::vcs::checkpoints::folders::ThreadRef::from_value(&stores["thread"])?;
    let stores = crate::vcs::checkpoints::folders::ThreadStores::from_value(&stores["stores"]);
    let checkpoints = checkpoints.clone();
    tokio::task::spawn_blocking(move || checkpoints.thread_workspace(&thread, &stores))
        .await
        .ok()
        .flatten()
}

impl Turns {
    /// `stores::for_thread` for an app thread's payload.
    pub(super) fn thread_stores(&self, thread: &Map<String, Value>) -> Result<Value, String> {
        let project_id = text(thread, "projectId").to_owned();
        let worktree = thread
            .get("worktreePath")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let side_chat = thread
            .get("lineage")
            .is_some_and(|lineage| lineage["sideChat"] == true);
        self.db
            .read(|transaction| {
                super::stores::for_thread(transaction, &project_id, worktree.as_deref(), side_chat)
            })
            .map_err(|error| error.to_string())
    }

    /// The `provider-turn.start` effect. `Err` says why the turn did not start; the run is then
    /// settled as failed. A panic is a failure to start too.
    pub async fn start(self: &Arc<Self>, thread_id: &str, run_id: &str) -> Result<(), String> {
        let db = self.db.clone();
        let (thread, run) = (thread_id.to_owned(), run_id.to_owned());
        let context = caught(blocking(move || {
            db.read(|transaction| read(transaction, &thread, &run))
                .map_err(|error: rusqlite::Error| error.to_string())
        }));
        let context = match context.await {
            Ok(Ok(Ok(Some(context)))) => context,
            Ok(Ok(Ok(None))) => return Ok(()),
            Ok(Ok(Err(error)) | Err(error)) => {
                return self.not_started(thread_id, run_id, error.into()).await;
            }
            Err(Panicked) => {
                return self
                    .not_started(thread_id, run_id, broken::not_started())
                    .await;
            }
        };
        let instance_id = text(&context.run, "providerInstanceId");
        let session_id = session_id(&context.provider_thread, instance_id, thread_id);
        let ingested = AtomicBool::new(false);
        let started = self
            .on_session(
                &session_id,
                broken::STARTING,
                self.start_run(context, &ingested),
            )
            .await;
        match started {
            // The run's stream ends with the session let go of, and settles the run.
            Err(message) if ingested.load(Ordering::SeqCst) => Err(message),
            Err(_) => {
                self.not_started(thread_id, run_id, broken::not_started())
                    .await
            }
            Ok(Ok(true)) => Ok(()),
            Ok(Ok(false)) => {
                self.idle_without_turn(thread_id).await;
                Ok(())
            }
            Ok(Err(Failure::BeforeRunning(not_started))) => {
                self.not_started(thread_id, run_id, not_started).await
            }
            Ok(Err(Failure::Settled { failed })) => {
                self.idle_without_turn(thread_id).await;
                let options = super::queue::Options {
                    failed_run_id: failed.then(|| run_id.to_owned()),
                    ended_run_id: Some(run_id.to_owned()),
                    ..Default::default()
                };
                let (turns, thread) = (self.clone(), thread_id.to_owned());
                let _ = tokio::task::spawn_blocking(move || turns.start_queued(&thread, &options))
                    .await;
                Ok(())
            }
        }
    }

    /// Settles a run whose turn did not start as failed, then starts the thread's next queued one.
    /// Always `Err`, with why it did not.
    pub(super) async fn not_started(
        self: &Arc<Self>,
        thread_id: &str,
        run_id: &str,
        not_started: NotStarted,
    ) -> Result<(), String> {
        self.idle_without_turn(thread_id).await;
        let message = not_started.message.clone();
        self.settle_start_failure(thread_id, run_id, not_started)
            .await;
        self.retry_continuation_start(thread_id, run_id);
        let options = super::queue::Options {
            failed_run_id: Some(run_id.to_owned()),
            ended_run_id: Some(run_id.to_owned()),
            ..Default::default()
        };
        let (turns, thread) = (self.clone(), thread_id.to_owned());
        let _ = tokio::task::spawn_blocking(move || turns.start_queued(&thread, &options)).await;
        Err(message)
    }

    /// A session that was kept for a turn that did not start goes idle again. One an earlier
    /// turn still runs on stays busy until that turn has been read to its end.
    async fn idle_without_turn(self: &Arc<Self>, thread_id: &str) {
        let kept: Vec<_> = self
            .sessions
            .lock()
            .await
            .values()
            .filter(|session| {
                session.thread_id == thread_id
                    && session.busy.load(Ordering::SeqCst)
                    && session.consumers.load(Ordering::SeqCst) == 0
            })
            .cloned()
            .collect();
        for session in kept {
            self.mark_idle(thread_id, &session);
        }
    }

    /// Starts the run's turn; whether its events are ingested, which settles it. `ingested` says
    /// so as soon as they are, for a start that panics after.
    async fn start_run(
        self: &Arc<Self>,
        context: Context,
        ingested: &AtomicBool,
    ) -> Result<bool, Failure> {
        if !self.adapters_attached() {
            return Err(Failure::from(super::NOT_ATTACHED.to_owned()));
        }
        // A turn sent while the server starts waits for the instances its adapter launches from.
        if let Some(providers) = self.providers() {
            providers.ready().await;
        }
        let thread_id = text(&context.thread, "id").to_owned();
        let instance_id = text(&context.run, "providerInstanceId").to_owned();
        // A run another writer moved on since it was claimed starts nothing.
        let Some(side_chat_handoff) = self.side_chat_handoff(&thread_id, &context).await? else {
            return Ok(false);
        };
        // `providerMessage`: what the provider is sent, the Resume's own or the one it resends.
        let provider_message = context
            .provider_message
            .as_ref()
            .unwrap_or(&context.message);
        let user_text = provider_message["text"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let attachments = provider_message["attachments"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        // A command the server answers itself settles the run before anything starts.
        if may_answer_itself(&user_text, &attachments)
            && let Some(settle) = self.command_before_start(&context, &user_text).await?
        {
            let failed = settle.status == "failed";
            self.settle_before_start(&thread_id, text(&context.run, "id"), settle)
                .await;
            return Err(Failure::Settled { failed });
        }
        if let Some(missing) = super::folder::missing(&context.thread, &context.cwd).await {
            return Err(Failure::from(missing));
        }
        let compact = super::commands::is_compaction(&user_text, &attachments);
        let slash_command = super::commands::is_slash_command_message(&user_text);
        let stores = self.thread_stores(&context.thread).map_err(Failure::from)?;
        let mut runtime_policy = runtime_policy(&context.thread, &context.cwd);
        if let Some(workspace) = runtime_workspace(&self.checkpoints, &stores).await {
            runtime_policy["workspace"] = workspace;
        }
        if let Some(project_root) = stores["stores"]["project"]["workspaceRoot"].as_str()
            && self.is_scratch_root(project_root)
        {
            runtime_policy["scratch"] = json!(true);
        }
        let model_selection = context.run["modelSelection"].clone();
        // `forkBaseline`: the folders' state before the turn, while the session opens. Side
        // chats share the parent's worktree; a snapshot would capture the parent's edits.
        let baseline = {
            let checkpoints = self.checkpoints.clone();
            let thread = crate::vcs::checkpoints::folders::ThreadRef::from_value(&stores["thread"]);
            let side_chat = thread.is_none();
            let input = crate::vcs::checkpoints::BaselineInput {
                scope: context.scope.clone(),
                ordinal_within_scope: baseline_ordinal(&context.run),
                source_ordinal_within_scope: None,
                thread,
                stores: crate::vcs::checkpoints::folders::ThreadStores::from_value(
                    &stores["stores"],
                ),
            };
            tokio::spawn(async move {
                if side_chat {
                    return;
                }
                if let Err(error) = checkpoints.capture_baseline(input).await {
                    tracing::warn!(
                        %error,
                        "checkpoint baseline capture failed; starting provider without a baseline"
                    );
                }
            })
        };
        let (session, opened_fresh) = self
            .open_session(
                &thread_id,
                &context.provider_thread,
                &instance_id,
                &model_selection,
                &runtime_policy,
            )
            .await
            .map_err(Failure::from)?;
        let broken_native_thread = context.provider_thread["status"] == "error";
        let opens_fresh_session = opens_fresh_session(&context.provider_thread, opened_fresh);
        let (pending_handoffs, _) = self
            .db
            .read(|transaction| {
                super::handoff::pending(
                    transaction,
                    &thread_id,
                    &context.run,
                    &context.provider_thread,
                )
            })
            .map_err(|error| Failure::from(error.to_string()))?;
        // A compaction carries no inline history, so with a full summary still pending the native
        // session holds none of the conversation: compacting it would summarize nothing.
        if compacts_without_history(
            compact,
            session.has_operation(Operation::InjectHistory),
            &pending_handoffs,
            context.provider_thread["nativeThreadRef"]["nativeId"].as_str(),
        ) {
            self.settle_before_start(
                &thread_id,
                text(&context.run, "id"),
                empty_compaction(&session.driver),
            )
            .await;
            return Err(Failure::Settled { failed: true });
        }

        // A provider that cannot truncate lost the kept conversation in a rewind: the run moves
        // to a fresh native session with it handed over (`handoff`).
        let run_ordinal = context.run["ordinal"].as_i64().unwrap_or(0);
        let recovering = {
            let (thread, provider_thread) = (&context.thread, &context.provider_thread);
            self.db
                .read(|transaction| {
                    super::rollback::native_session_misses_kept_turns(
                        transaction,
                        thread,
                        provider_thread,
                        run_ordinal,
                    )
                })
                .map_err(|error| Failure::from(error.to_string()))?
        };
        let mut recovery = if recovering {
            match self
                .recover_context(
                    &session,
                    &context,
                    &model_selection,
                    &runtime_policy,
                    super::handoff::RecoveryReason::NativeSessionLacksKeptTurns,
                )
                .await
                .map_err(Failure::from)?
            {
                Some(recovered) => Some(recovered),
                None => return Ok(false),
            }
        } else {
            None
        };

        let native_fork = self
            .db
            .read(|transaction| {
                super::fork::native_fork(transaction, &thread_id, text(&context.run, "id"))
            })
            .map_err(|error| Failure::from(error.to_string()))?
            .map_err(Failure::from)?;

        // Load the provider thread into the session.
        let provider_thread_id = text(&context.provider_thread, "id").to_owned();
        let wanted = load_key(&context.provider_thread, &model_selection, &runtime_policy);
        let already_loaded = !broken_native_thread
            && session
                .loaded
                .lock()
                .map_err(|_| "The loaded provider thread registry is poisoned. Restart the server before retrying.".to_owned())?
                .get(&thread_id)
                == Some(&wanted);
        let source = load(
            recovery.as_ref(),
            already_loaded,
            native_fork.as_ref(),
            &context.provider_thread,
        );
        let loaded = match source {
            Load::Recovered((replacement, _)) => replacement.clone(),
            Load::Held => context.provider_thread.clone(),
            Load::Fork(fork) => {
                let forked = session
                    .runtime
                    .run(
                        Operation::ForkThread,
                        fork.input(&thread_id, &model_selection, &runtime_policy),
                    )
                    .await
                    .map_err(|error| NotStarted::of("fork the provider thread", &error))?;
                forked_thread(&forked).map_err(Failure::from)?
            }
            Load::Ensure => session
                .runtime
                .run(
                    Operation::EnsureThread,
                    ensure_input(
                        &context.thread,
                        &context.provider_thread,
                        &session.id,
                        &model_selection,
                        &runtime_policy,
                    ),
                )
                .await
                .map_err(|error| NotStarted::of("ensure a provider thread", &error))?
                .as_object()
                .cloned()
                .unwrap_or_default(),
            Load::Resume => match session
                .runtime
                .run(
                    Operation::ResumeThread,
                    resume_input(
                        &thread_id,
                        &context.provider_thread,
                        &model_selection,
                        &runtime_policy,
                    ),
                )
                .await
            {
                Ok(resumed) => resumed.as_object().cloned().unwrap_or_default(),
                Err(error) if should_recover_resume_failure(&error) => {
                    match self
                        .recover_context(
                            &session,
                            &context,
                            &model_selection,
                            &runtime_policy,
                            super::handoff::RecoveryReason::ResumeFailed {
                                opens_fresh_session,
                            },
                        )
                        .await
                        .map_err(Failure::from)?
                    {
                        Some((replacement, recovered)) => {
                            recovery = Some((replacement.clone(), recovered));
                            replacement
                        }
                        None => return Ok(false),
                    }
                }
                Err(error) => {
                    return Err(NotStarted::of("resume a provider thread", &error).into());
                }
            },
        };
        session
            .loaded
            .lock()
            .map_err(|_| "The loaded provider thread registry is poisoned. Restart the server before retrying.".to_owned())?
            .insert(
                thread_id.clone(),
                load_key(&loaded, &model_selection, &runtime_policy),
            );

        // `prepareRetryHandoff`: what earlier runs that never reached the provider said. A
        // recovered session already starts from a summary of every earlier run.
        let missed = if recovery.is_none() {
            let native = loaded
                .get("nativeThreadRef")
                .and_then(|reference| reference["nativeId"].as_str())
                .map(str::to_owned);
            self.db
                .read(|transaction| {
                    super::handoff::missed(
                        transaction,
                        &thread_id,
                        &context.run,
                        &context.provider_thread,
                        native.as_deref(),
                    )
                })
                .map_err(|error| Failure::from(error.to_string()))?
        } else {
            None
        };
        // A Resume with no pending context to prompt with needs the provider's native resume.
        let pending = PendingContext {
            handoffs: !pending_handoffs.is_empty(),
            side_chat: side_chat_handoff.is_some(),
            recovery: recovery.is_some(),
            restart_note: !context.restart_note.is_empty(),
            missed: missed.as_ref().is_some_and(|missed| !missed.is_empty()),
        };
        if resume_unsupported(
            context.resume,
            session.has_operation(Operation::ResumeTurn),
            pending,
        ) {
            self.settle_before_start(
                &thread_id,
                text(&context.run, "id"),
                resume_unsupported_settle(failure(RESUME_UNSUPPORTED)),
            )
            .await;
            return Err(Failure::Settled { failed: true });
        }

        // The running transition.
        let context_usage = self
            .handoff_usage(&session, &context, &loaded)
            .await
            .map_err(Failure::from)?;
        let now = iso(Timestamp::now().as_millisecond());
        let running = running(
            &RunningFacts {
                thread: &context.thread,
                run: &context.run,
                attempt: &context.attempt,
                root_node: &context.root_node,
                stored: &context.provider_thread,
                loaded: &loaded,
                driver: &session.driver,
                session_id: &session.id,
                now: &now,
            },
            context_usage,
        );
        let run_id = text(&context.run, "id").to_owned();
        let attempt_id = text(&context.attempt, "id").to_owned();
        let root_id = text(&context.root_node, "id").to_owned();
        let mut events = running_events(
            &running,
            RunningEvents {
                thread_id: &thread_id,
                instance_id: &instance_id,
                driver: &session.driver,
                now: &now,
                session: session.reported()?,
                fork_consumed: native_fork
                    .as_ref()
                    .map(|fork| fork.consumed(&running.provider_thread, &now)),
                recovered_item: recovery
                    .as_ref()
                    .map(|(_, recovered)| recovered.item.clone()),
            },
        );
        let Running {
            provider_thread: running_thread,
            run: running_run,
            attempt: running_attempt,
            root_node: running_root,
            native_thread_id,
        } = running;
        let session_writer = Writer {
            command_id: None,
            event_command_id: None,
            provider_session_id: Some(&session.id),
        };
        let mut writers = vec![session_writer];
        writers.resize(events.len(), Writer::default());
        let db = self.db.clone();
        let (guard_thread, guard_run, guard_attempt) =
            (thread_id.clone(), run_id.clone(), attempt_id.clone());
        let provider_thread_for_turns = provider_thread_id.clone();
        let native_for_turns = native_thread_id.clone();
        // From this write until its events are ingested nothing settles the run, so what could
        // panic is done before it.
        let streaming = self.streaming_mode(text(&context.thread, "projectId"));
        // Effects run on a blocking thread, so the writes here block it.
        let written = db
            .write(|transaction| {
                if !run_current(
                    transaction,
                    &guard_thread,
                    &guard_run,
                    &guard_attempt,
                    "starting",
                )? {
                    return Ok::<_, rusqlite::Error>(None);
                }
                let has_turns = native_fork.is_some()
                    || native_thread_has_turns(
                        transaction,
                        &provider_thread_for_turns,
                        native_for_turns.as_deref(),
                    )?;
                let mut batch = Batch::default();
                write_events(transaction, &mut batch, &mut events, &writers)?;
                batch.finish(transaction)?;
                // The thread as the turn sees it, with the running provider thread active.
                let app_thread = thread::read(transaction, &guard_thread)?
                    .and_then(Result::ok)
                    .map(|thread| thread.0);
                let related = routable_subagents(transaction, &guard_thread)?;
                Ok(Some((has_turns, app_thread, related)))
            })
            .map_err(|error| Failure::from(error.to_string()))?;
        let Some((
            native_thread_has_turns,
            app_thread,
            (related_threads, related_provider_threads),
        )) = written
        else {
            return Ok(false);
        };

        // Ingest the session's events, then start the turn.
        let run = Run {
            thread_id: thread_id.clone(),
            run: running_run,
            attempt: running_attempt,
            root_node: running_root,
            scope_id: context.scope_id.clone(),
            provider_thread_id: provider_thread_id.clone(),
            provider_thread: running_thread.clone(),
            instance_id: instance_id.clone(),
            session_id: session.id.clone(),
            delegated: false,
            related_threads,
            related_provider_threads,
        };
        run::execute(self.clone(), session.clone(), run, streaming);
        ingested.store(true, Ordering::SeqCst);
        // The run is running: a turn that fails now ends through its stream, the failure written
        // when the run settles. The effect that started it succeeded.
        let fail = |failure: Value, abandoned: bool| {
            session.hub.publish(&failed_start_terminal(
                &session.driver,
                &provider_thread_id,
                &ids::failed_provider_turn(&session.driver, &context.attempt),
                context.provider_turn_ordinal,
                failure,
                abandoned,
            ));
        };

        // The turn starts once the baseline is captured.
        let _ = baseline.await;
        // `startWithHandoffs`: the handed over conversation rides ahead of the user's text; a
        // command's turn leaves it for the next turn.
        let user_text = with_sender_note(
            provider_message,
            &crate::composer_context::message_for_provider(provider_message),
        );
        // The note of work a restart cut rides ahead of the message, in the budget too.
        let restart_note = context.restart_note.as_str();
        let budget_text = budget_text(&user_text, restart_note);
        let mut delivered_context = String::new();
        let mut delivered = Vec::new();
        let pending = self.db.read(|transaction| {
            super::handoff::pending(transaction, &thread_id, &context.run, &running_thread)
        });
        let (mut handoffs, delivered_items) = match pending {
            Ok(pending) => pending,
            Err(error) => {
                fail(
                    failure(&error.to_string()),
                    abandons_conversation(None, recovery.is_some()),
                );
                return Ok(true);
            }
        };
        let mut attachments = attachments;
        // Missed images ride on the prompt, which a native resume does not send.
        let mut carried_missed = false;
        if let Some(missed) = missed {
            if !missed.items.is_empty() {
                let created_at = iso(Timestamp::now().as_millisecond());
                let prepared = super::handoff::prepare_provider_handoff(
                    OwnHistory {
                        thread_id: &thread_id,
                        run_id: &run_id,
                        provider_thread_id: text(&context.provider_thread, "id"),
                        from_instance: &instance_id,
                        to_instance: &instance_id,
                        covered: (missed.from, missed.to),
                        runs: &missed.runs,
                        items: &missed.items,
                        created_at: &created_at,
                    }
                    .retry(),
                );
                handoffs.push(prepared.handoff);
            }
            // Missed images ride on the prompt, as history delivery is text only.
            if !compact && !slash_command {
                (attachments, carried_missed) = carry_missed(missed.attachments, attachments);
            }
        }
        if !handoffs.is_empty() {
            // The native context estimate only counts against a known model window, which the
            // providers own mode runs do not report.
            let delivery = super::handoff::deliver_context_handoffs(
                session.runtime.as_ref(),
                super::handoff::DeliverInput {
                    handoffs: &handoffs,
                    provider_thread: &running_thread,
                    model_selection: &model_selection,
                    cwd: &context.cwd,
                    user_text: &budget_text,
                    attachments: &attachments,
                    native_context_estimate: 0,
                    already_delivered_item_ids: &delivered_items,
                    defer_inline: compact || slash_command,
                },
                |records| self.persist_handoffs(&thread_id, &context.run, records),
            )
            .await;
            match delivery {
                Ok(delivery) => {
                    delivered = delivery.delivered;
                    delivered_context = delivery.context;
                }
                Err(error) => {
                    tracing::warn!(%error, "the kept conversation could not be handed over");
                }
            }
        }
        // Like history, the side chat context waits for a turn that sends a prompt.
        let side_chat_context =
            side_chat_context(side_chat_handoff.as_ref(), compact, slash_command);
        let prompt = prompt(&PromptFacts {
            user_text: &user_text,
            delivered_context: &delivered_context,
            side_chat_context,
            restart_note,
            carried_missed,
            resume: context.resume,
            slash_command,
        });
        let input = turn_input(&TurnFacts {
            app_thread: app_thread.as_ref(),
            thread_id: &thread_id,
            run_id: &run_id,
            run_ordinal: &context.run["ordinal"],
            provider_turn_ordinal: context.provider_turn_ordinal,
            native_thread_has_turns,
            attempt_id: &attempt_id,
            root_node_id: &root_id,
            provider_thread: &running_thread,
            message: &context.message,
            prompt: &prompt,
            user_text: &user_text,
            attachments: &attachments,
            model_selection: &model_selection,
            runtime_policy: &runtime_policy,
        });
        let operation = turn_operation(
            prompt.resume,
            compact,
            session.has_operation(Operation::CompactThread),
            session.has_operation(Operation::ResumeTurn),
        );
        let started = match operation {
            Ok(operation) => self
                .start_turn(
                    &session,
                    &running_thread,
                    match operation {
                        TurnOperation::ResumeTurn => Operation::ResumeTurn,
                        TurnOperation::StartTurn => Operation::StartTurn,
                        TurnOperation::CompactThread => Operation::CompactThread,
                    },
                    input,
                )
                .await
                .map_err(|error| {
                    let abandoned = abandons_conversation(error.data(), recovery.is_some());
                    let described = described_failure(error.data());
                    (
                        described.unwrap_or_else(|| failure(&error.to_string())),
                        abandoned,
                    )
                }),
            Err(unsupported) => Err((failure(unsupported), false)),
        };
        if let Err((failure, abandoned)) = started {
            fail(failure, abandoned);
            return Ok(true);
        }
        // After the provider accepted the turn, the handed over conversation is delivered, and
        // so is the side chat's context it carried.
        delivered.extend(side_chat_delivered(
            side_chat_context,
            side_chat_handoff.as_ref(),
            &running_thread,
        ));
        self.persist_handoffs(&thread_id, &context.run, &delivered);
        Ok(true)
    }

    /// The side chat's context the run carries (`turns::start::side_chat`). `None` when the run
    /// stopped starting before the context was retired.
    async fn side_chat_handoff(
        &self,
        thread_id: &str,
        context: &Context,
    ) -> Result<Option<Option<Map<String, Value>>>, Failure> {
        let carried = self
            .db
            .read(|transaction| {
                super::handoff::side_chat_pending(transaction, thread_id, &context.run)
            })
            .map_err(|error| Failure::from(error.to_string()))?;
        let scheduled = || {
            self.db
                .read(|transaction| {
                    super::boundary::is_scheduled_fresh_run(transaction, thread_id, &context.run)
                })
                .map_err(|error| Failure::from(error.to_string()))
        };
        let carried = match side_chat(&context.run, carried, scheduled)? {
            SideChat::Carry(carried) => return Ok(Some(carried)),
            SideChat::Retire(carried) => carried,
        };
        let updated_at = iso(Timestamp::now().as_millisecond());
        let mut events = retired_side_chat(carried, thread_id, &context.run, &updated_at);
        let retired = self
            .write_if_starting(
                thread_id,
                text(&context.run, "id"),
                text(&context.attempt, "id"),
                &mut events,
            )
            .map_err(Failure::from)?;
        Ok(retired.then_some(None))
    }

    /// The thread's live session, or a new one: `session.open`, then `provider-session.attached`.
    pub(super) async fn session(
        &self,
        thread_id: &str,
        provider_thread: &Map<String, Value>,
        instance_id: &str,
        model_selection: &Value,
        runtime_policy: &Value,
    ) -> Result<Arc<Session>, String> {
        self.open_session(
            thread_id,
            provider_thread,
            instance_id,
            model_selection,
            runtime_policy,
        )
        .await
        .map(|(session, _)| session)
        .map_err(|not_started| not_started.message)
    }

    /// Like [`Self::session`], also reporting whether a new session was opened (`true`) or a live
    /// one was reused (`false`).
    async fn open_session(
        &self,
        thread_id: &str,
        provider_thread: &Map<String, Value>,
        instance_id: &str,
        model_selection: &Value,
        runtime_policy: &Value,
    ) -> Result<(Arc<Session>, bool), NotStarted> {
        let thread_id = thread_id.to_owned();
        let held_id = provider_thread["providerSessionId"].as_str();
        let mut sessions = loop {
            let sessions = self.sessions.lock().await;
            let closing = {
                let closing = self.closing_sessions
                    .lock()
                    .map_err(|_| NotStarted::from(
                        "The provider session close registry is poisoned. Restart the server before retrying.".to_owned()
                    ))?;
                held_id.and_then(|id| closing.get(id).cloned())
            };
            let Some(mut closing) = closing else {
                break sessions;
            };
            drop(sessions);
            // The sender is dropped once teardown has finished.
            let _ = closing.changed().await;
        };
        // The provider thread's session, or with none named, the thread's on the instance.
        let live = match held_id {
            Some(id) => sessions.get(id),
            None => sessions
                .values()
                .find(|session| session.thread_id == thread_id),
        };
        if let Some(session) = live
            && session.thread_id == thread_id
            && session.instance_id == instance_id
        {
            self.mark_busy(session)?;
            self.mcp.touch(&thread_id);
            return Ok((session.clone(), false));
        }
        let session_id = session_id(provider_thread, instance_id, &thread_id);
        let adapter = self
            .adapter(instance_id)
            .ok_or_else(|| NotStarted::from(super::NOT_ATTACHED.to_owned()))?;
        // The adapter receives the thread's MCP tools with the open, and reads the native
        // session from the same registry that issued its token.
        let facts = self.mcp_facts(&thread_id).await;
        let background_wait = facts.is_some()
            && adapter
                .capabilities(instance_id)
                .await
                .is_ok_and(|capabilities| waits_in_background(&capabilities));
        let prepared = facts.as_ref().and_then(|facts| {
            self.mcp.prepare(&crate::mcp::Prepare {
                thread_id: &thread_id,
                provider_instance_id: instance_id,
                subagent: facts.subagent,
                background_wait,
                device: crate::mcp::device_tools(&self.settings(), facts.project_id.as_deref()),
                mac_app: tern_server_devices::mac_app::enabled(&self.settings()),
            })
        });
        let credential = prepared
            .as_ref()
            .map(|session| session.credential_id.clone());
        let hub = Arc::new(super::Hub::new(adapter.name()));
        {
            let mut routes = self.routes().inspect_err(|_| {
                if let Some(credential) = &credential {
                    self.mcp.release(&thread_id, credential);
                }
            })?;
            routes.insert(session_id.clone(), hub.clone());
        }
        let mut input = open_input(
            &thread_id,
            &session_id,
            model_selection,
            runtime_policy,
            provider_thread,
        );
        if let (Some(session), Some(facts)) = (&prepared, facts) {
            let settings = self.settings.clone();
            let mcp = self.mcp.clone();
            let tools = tokio::task::spawn_blocking(move || {
                let resolved = settings.for_bridge(&settings.current());
                mcp.provider_tools(
                    &resolved,
                    facts.project_id.as_deref(),
                    facts.tool_overrides.as_ref(),
                )
            })
            .await
            .unwrap_or_else(|_| json!({"servers": [], "disabledSkills": []}));
            input["mcpSession"] = json!({
                "environmentId": self.mcp.environment_id.get().cloned().unwrap_or_default(),
                "providerSessionId": session.credential_id,
                "endpoint": session.endpoint,
                "authorizationHeader": session.authorization_header,
                "capabilities": session.capabilities,
                "tools": tools,
            });
        }
        let opened = caught(async { adapter.open_session(instance_id, input).await });
        let runtime = match opened.await {
            Ok(Ok(opened)) => opened,
            failed => {
                self.unroute(&session_id);
                if let Some(credential) = &credential {
                    self.mcp.release(&thread_id, credential);
                }
                return Err(match failed {
                    Ok(Err(error)) => NotStarted::of("open a provider session", &error),
                    _ => broken::not_started(),
                });
            }
        };
        let provider_session = runtime.opened().provider_session.clone();
        let driver = session_driver(&provider_session);
        let session = Arc::new(Session {
            id: session_id.clone(),
            thread_id: thread_id.clone(),
            instance_id: instance_id.to_owned(),
            driver: driver.clone(),
            provider_session: std::sync::Mutex::new(provider_session.clone()),
            ends_work_with_process: runtime.opened().background_tasks_end_with_process,
            _agent_guard: self.track_agent(),
            runtime,
            broken: Default::default(),
            loaded: Default::default(),
            hub,
            consumers: Default::default(),
            busy: Default::default(),
            idle_release: Default::default(),
            gone: Default::default(),
            lost: Default::default(),
            mcp_credential: std::sync::Mutex::new(
                credential.map(|credential| (thread_id.clone(), credential)),
            ),
        });
        let now = iso(Timestamp::now().as_millisecond());
        let mut attached = [attached(
            &thread_id,
            &driver,
            instance_id,
            &now,
            provider_session,
        )];
        let writer = [Writer {
            command_id: None,
            event_command_id: None,
            provider_session_id: Some(&session_id),
        }];
        let kept = caught_blocking(|| -> Result<(), NotStarted> {
            self.db
                .write(|transaction| {
                    let mut batch = Batch::default();
                    write_events(transaction, &mut batch, &mut attached, &writer)?;
                    batch.finish(transaction)
                })
                .map_err(|error: rusqlite::Error| error.to_string())?;
            Ok(self.mark_busy(&session)?)
        });
        if let Err(not_started) = kept.unwrap_or_else(|_| Err(broken::not_started())) {
            // Nothing else holds the session yet, so its agent would run on unseen.
            self.close(&session).await;
            return Err(not_started);
        }
        sessions.insert(session_id, session.clone());
        Ok((session, true))
    }

    /// What a thread's MCP session is prepared from (`turns::start::McpFacts`).
    async fn mcp_facts(&self, thread_id: &str) -> Option<McpFacts> {
        let (db, thread_id) = (self.db.clone(), thread_id.to_owned());
        let payload = tokio::task::spawn_blocking(move || {
            db.read(|transaction| {
                transaction
                    .query_row(
                        "SELECT payload_json FROM orchestration_v2_projection_threads \
                         WHERE thread_id = ?1",
                        [&thread_id],
                        |row| row.get::<_, String>(0),
                    )
                    .optional()
            })
        })
        .await
        .ok()?
        .ok()??;
        let thread: Value = serde_json::from_str(&payload).ok()?;
        Some(McpFacts::of(&thread))
    }

    /// `settleRunBeforeStart` for a turn that could not start: an error item, then the run, its
    /// attempt and its root node failed, if the run is still starting.
    async fn settle_start_failure(&self, thread_id: &str, run_id: &str, not_started: NotStarted) {
        self.settle_before_start(
            thread_id,
            run_id,
            start_failure(not_started.failure, &not_started.message),
        )
        .await;
    }

    /// `settleRunBeforeStart`: an item, then the run, its attempt and its root node settled, and
    /// the provider thread let go when asked, if the run is still starting.
    async fn settle_before_start(&self, thread_id: &str, run_id: &str, settle: Settle) {
        let db = self.db.clone();
        let (thread_id, run_id) = (thread_id.to_owned(), run_id.to_owned());
        let settled = tokio::task::spawn_blocking(move || {
            db.write(|transaction| {
                let Some(records) = records(transaction, &thread_id, &run_id)? else {
                    return Ok::<_, rusqlite::Error>(());
                };
                let now = iso(Timestamp::now().as_millisecond());
                let ordinal: i64 = transaction
                    .prepare_cached(
                        "SELECT COALESCE(MAX(json_extract(payload_json, '$.ordinal')), 0) + 1 \
                         FROM orchestration_v2_projection_turn_items WHERE run_id = ?1",
                    )?
                    .query_row([&run_id], |row| row.get(0))?;
                let item_id = ids::run_signal_item(&run_id, settle.signal);
                let mut events = settle_events(
                    &SettleFacts {
                        item_id: &item_id,
                        thread_id: &thread_id,
                        run_id: &run_id,
                        run: &records.run,
                        attempt: &records.attempt,
                        root_node: &records.root_node,
                        provider_thread: &records.provider_thread,
                        ordinal,
                        now: &now,
                    },
                    &settle,
                    &FailureOf {
                        compaction: &|summary| {
                            make_provider_failure(&ProviderFailureInput {
                                class: Some("validation_error"),
                                message: summary,
                                ..ProviderFailureInput::default()
                            })
                        },
                        terminal: &|failure| terminal_failure(failure).into_owned(),
                    },
                );
                let writers = vec![Writer::default(); events.len()];
                let mut batch = Batch::default();
                write_events(transaction, &mut batch, &mut events, &writers)?;
                batch.finish(transaction)
            })
        })
        .await;
        if !matches!(settled, Ok(Ok(()))) {
            tracing::warn!("a run that could not start was not settled");
        }
    }
}

/// The provider session a run opens or finds: the one its provider thread names, or the thread's
/// on the instance.
pub(super) fn session_id(
    provider_thread: &Map<String, Value>,
    instance_id: &str,
    thread_id: &str,
) -> String {
    provider_thread["providerSessionId"].as_str().map_or_else(
        || ids::provider_session(instance_id, thread_id),
        str::to_owned,
    )
}

/// `makeProviderFailure` for a turn that did not start, from a failure the adapter did not
/// describe.
fn failure(message: &str) -> Value {
    make_provider_failure(&ProviderFailureInput {
        class: Some("provider_error"),
        message: Some(message),
        ..ProviderFailureInput::default()
    })
}

/// An adapter's failure as the turn reports it: upstream's message first, then the causes and
/// what to do. The whole encoded error goes to the log, which keeps what the text leaves out.
fn explain_failure(operation: &str, error: &AdapterError) -> String {
    let data = error.data().map(Value::to_string).unwrap_or_default();
    tracing::warn!(%error, %data, "failed to {operation}");
    error.explained()
}

/// Whether a failed `ResumeThread` should recover in a fresh native session instead of failing the
/// turn (`turns::start::recovers_resume_failure`, from what the adapter's error reports).
fn should_recover_resume_failure(error: &AdapterError) -> bool {
    let described = described_failure(error.data());
    recovers_resume_failure(&ResumeFailure {
        failed: matches!(
            error,
            AdapterError::Failed(failure) if failure.code == tern_server_bridge::RpcError::FAILED
        ),
        thread_in_use: error.tag() == Some(tern_server_provider::error::THREAD_IN_USE),
        described: described.as_ref(),
        data: error.data(),
    })
}

/// Whether the thread has a user message other than `/compact`.
fn has_conversation(transaction: &Transaction<'_>, thread_id: &str) -> rusqlite::Result<bool> {
    let mut statement = transaction.prepare_cached(
        "SELECT json_extract(payload_json, '$.text'), json_extract(payload_json, '$.attachments') \
         FROM orchestration_v2_projection_messages WHERE thread_id = ?1 AND role = 'user'",
    )?;
    let mut rows = statement.query([thread_id])?;
    while let Some(row) = rows.next()? {
        let text: Option<String> = row.get(0)?;
        let attachments: Option<String> = row.get(1)?;
        let attachments: Vec<Value> = attachments
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        if !super::commands::is_compaction(text.as_deref().unwrap_or_default(), &attachments) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The native thread an account command targets, and its instance (`turns::start::command_target`,
/// from the thread's provider threads and its earlier runs read here).
fn command_target(
    transaction: &Transaction<'_>,
    context: &Context,
) -> rusqlite::Result<(Option<String>, Option<String>)> {
    let thread_id = text(&context.thread, "id");
    let native: Vec<(String, String)> = transaction
        .prepare_cached(
            "SELECT provider_thread_id, json_extract(payload_json, '$.providerInstanceId') \
             FROM orchestration_v2_projection_provider_threads \
             WHERE thread_id = ?1 AND owner_node_id IS NULL \
               AND json_type(payload_json, '$.nativeThreadRef') = 'object'",
        )?
        .query_map([thread_id], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let ordinal = context.run["ordinal"].as_i64().unwrap_or(0);
    let mut statement = transaction.prepare_cached(
        "SELECT json_extract(payload_json, '$.providerThreadId') \
         FROM orchestration_v2_projection_runs WHERE thread_id = ?1 AND ordinal < ?2 \
         ORDER BY ordinal DESC",
    )?;
    let previous = statement
        .query_map(rusqlite::params![thread_id, ordinal], |row| {
            row.get::<_, Option<String>>(0)
        })?
        .filter_map(Result::ok)
        .flatten();
    Ok(tern_server_threads_model::turns::start::command_target(
        native,
        previous,
        context.thread["activeProviderThreadId"].as_str(),
        text(&context.provider_thread, "id"),
    ))
}

impl Turns {
    /// The context usage the running provider thread carries (`contextUsageForHandoff`): what
    /// the native thread measured last (`latestNativeContextUsage`) over the usage the thread
    /// holds, while the session runs the same native thread. On another model only the tokens
    /// used carry over, with the window the session reports for it unless the measure still
    /// holds (`canReuseContextUsage`, `getModelContextWindow`).
    async fn handoff_usage(
        &self,
        session: &Session,
        context: &Context,
        loaded: &Map<String, Value>,
    ) -> Result<Value, String> {
        let stored = &context.provider_thread;
        let thread_id = text(&context.thread, "id");
        let (measured, earlier_selection) = self
            .db
            .read(|transaction| measured_usage(transaction, thread_id, stored, &context.run))
            .map_err(|error| error.to_string())?;
        let selection = &context.run["modelSelection"];
        let (previous_usage, previous_selection) =
            match handoff_usage(loaded, stored, measured, earlier_selection, selection) {
                Usage::Carry(usage) => return Ok(usage),
                Usage::Ask {
                    usage,
                    previous_selection,
                } => (usage, previous_selection),
            };
        let answer = session
            .runtime
            .context_window(json!({
                "modelSelection": selection,
                "previousSelection": previous_selection,
                "cwd": context.cwd,
            }))
            .await
            .map_err(|error| error.to_string())?;
        Ok(windowed_usage(&previous_usage, &answer))
    }

    /// What the server does itself with a turn whose message opens with `/`, before it starts: an
    /// empty thread's `/compact` fails, and a provider's sign-out command signs it out
    /// (`tryHandlePromptCommand`). `None` when the provider takes the command.
    async fn command_before_start(
        &self,
        context: &Context,
        user_text: &str,
    ) -> Result<Option<Settle>, Failure> {
        let thread_id = text(&context.thread, "id");
        let ((native_thread, native_instance), conversation) = self
            .db
            .read(|transaction| {
                Ok::<_, rusqlite::Error>((
                    command_target(transaction, context)?,
                    has_conversation(transaction, thread_id)?,
                ))
            })
            .map_err(|error| Failure::from(error.to_string()))?;
        let instance =
            native_instance.unwrap_or_else(|| text(&context.run, "providerInstanceId").to_owned());
        let provider_thread_id = text(&context.provider_thread, "id");
        let target = CommandTarget {
            instance: &instance,
            native_thread: native_thread.as_deref(),
            provider_thread_id,
        };
        if compacts_empty_thread(user_text, conversation) {
            return Ok(Some(command_settle(target, Command::EmptyThread)));
        }
        let message = context
            .provider_message
            .as_ref()
            .unwrap_or(&context.message);
        if self.adapter(&instance).is_none() {
            return Err(Failure::from(super::NOT_ATTACHED.to_owned()));
        }
        let handled = match self.providers() {
            Some(providers) => {
                providers
                    .try_handle_prompt_command(super::PromptCommand {
                        instance_id: instance.clone(),
                        text: crate::composer_context::message_for_provider(message),
                        has_attachments: false,
                        sent_by_person: sent_by_person(message),
                    })
                    .await
            }
            None => Ok(false),
        };
        Ok(prompt_command_settle(target, &handled, user_text))
    }
}

/// How a start failed before the running transition. After it, the run's stream settles it.
pub(super) enum Failure {
    BeforeRunning(NotStarted),
    /// Settled before it started, by the server: with whether it failed.
    Settled {
        failed: bool,
    },
}

/// Why a turn did not start.
pub(super) struct NotStarted {
    pub message: String,
    /// The failure the adapter described, such as a usage limit, which stands for the message.
    pub failure: Option<Value>,
}

impl NotStarted {
    /// The adapter could not do `operation`.
    pub(super) fn of(operation: &str, error: &AdapterError) -> Self {
        Self {
            message: explain_failure(operation, error),
            failure: described_failure(error.data()),
        }
    }
}

impl From<String> for NotStarted {
    fn from(message: String) -> Self {
        Self {
            message,
            failure: None,
        }
    }
}

impl<T: Into<NotStarted>> From<T> for Failure {
    fn from(error: T) -> Self {
        Self::BeforeRunning(error.into())
    }
}

/// `routableSubagents`: the child threads and provider threads of the thread's completed
/// provider-native subagents, which the new run takes if the provider resumes one. A running one
/// stays with the run that launched it.
fn routable_subagents(
    transaction: &Transaction<'_>,
    thread_id: &str,
) -> rusqlite::Result<(Vec<String>, Vec<String>)> {
    let rows: Vec<(Option<String>, Option<String>)> = transaction
        .prepare_cached(
            "SELECT child_thread_id, provider_thread_id FROM orchestration_v2_projection_subagents \
             WHERE thread_id = ?1 AND origin = 'provider_native' AND status = 'completed' \
             ORDER BY subagent_id ASC",
        )?
        .query_map([thread_id], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows.into_iter().fold(
        (Vec::new(), Vec::new()),
        |(mut threads, mut provider_threads), (thread, provider_thread)| {
            threads.extend(thread);
            provider_threads.extend(provider_thread);
            (threads, provider_threads)
        },
    ))
}

/// `latestNativeContextUsage`: the usage the latest provider turn of the stored provider thread's
/// native thread reported, with its run's model, and the model of the last run before this one
/// that started on the provider thread.
type Measured = (Option<(Map<String, Value>, Value)>, Option<Value>);

fn measured_usage(
    transaction: &Transaction<'_>,
    thread_id: &str,
    stored: &Map<String, Value>,
    run: &Map<String, Value>,
) -> rusqlite::Result<Measured> {
    let provider_thread_id = text(stored, "id");
    let measured = match stored
        .get("nativeThreadRef")
        .and_then(|reference| reference.get("nativeId"))
        .and_then(Value::as_str)
    {
        None => None,
        Some(native_id) => {
            let mut statement = transaction.prepare_cached(
                "SELECT json_extract(t.payload_json, '$.tokenUsage'), r.payload_json \
                 FROM orchestration_v2_projection_provider_turns t \
                 JOIN orchestration_v2_projection_run_attempts a ON a.attempt_id = t.run_attempt_id \
                 JOIN orchestration_v2_projection_runs r ON r.run_id = a.run_id \
                 WHERE t.thread_id = ?1 AND t.provider_thread_id = ?2 \
                   AND json_extract(t.payload_json, '$.tokenUsage') IS NOT NULL \
                   AND json_extract(a.payload_json, '$.nativeThreadId') = ?3 \
                   AND a.provider_thread_id = ?2 AND a.root_node_id = t.node_id \
                 ORDER BY t.rowid",
            )?;
            let rows = statement
                .query_map(
                    rusqlite::params![thread_id, provider_thread_id, native_id],
                    |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
                )?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            // A row that does not parse is passed over.
            latest_measured(rows.into_iter().filter_map(|(usage, run)| {
                Some((
                    serde_json::from_str::<Value>(&usage).ok()?,
                    serde_json::from_str::<Value>(&run).ok()?,
                ))
            }))
        }
    };
    let ordinal = run["ordinal"].as_i64().unwrap_or(i64::MAX);
    let earlier: Option<String> = transaction
        .prepare_cached(
            "SELECT json_extract(payload_json, '$.modelSelection') \
             FROM orchestration_v2_projection_runs \
             WHERE thread_id = ?1 AND ordinal < ?2 AND provider_thread_id = ?3 \
               AND json_extract(payload_json, '$.startedAt') IS NOT NULL \
             ORDER BY ordinal DESC LIMIT 1",
        )?
        .query_row(
            rusqlite::params![thread_id, ordinal, provider_thread_id],
            |row| row.get(0),
        )
        .optional()?
        .flatten();
    let earlier = earlier.and_then(|selection| serde_json::from_str(&selection).ok());
    Ok((measured, earlier))
}

/// The thread's rows of a projection table, for the restart note.
fn thread_records(
    transaction: &rusqlite::Transaction<'_>,
    table: &str,
    thread_id: &str,
) -> rusqlite::Result<Vec<Map<String, Value>>> {
    Ok(transaction
        .prepare_cached(&format!(
            "SELECT payload_json FROM orchestration_v2_projection_{table} WHERE thread_id = ?1"
        ))?
        .query_map([thread_id], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .filter_map(|text| serde_json::from_str(&text).ok())
        .collect())
}

/// The note a run's turn carries ahead of its message: the cut work no turn told the agent of
/// yet, or nothing (`turns::restart_note`, from the runs, turns and attempts read here).
fn restart_note_for_turn(
    transaction: &rusqlite::Transaction<'_>,
    thread_id: &str,
    run: &Map<String, Value>,
) -> rusqlite::Result<String> {
    let runs = crate::threads::control::runs(transaction, thread_id)?;
    let provider_turns = thread_records(transaction, "provider_turns", thread_id)?;
    let attempts = thread_records(transaction, "run_attempts", thread_id)?;
    let mut failed = None;
    let mut compactions = || {
        let messages = transaction
            .prepare_cached(
                "SELECT message_id, json_extract(payload_json, '$.text') \
                 FROM orchestration_v2_projection_messages WHERE thread_id = ?1",
            )
            .and_then(|mut statement| {
                statement
                    .query_map([thread_id], |row| {
                        Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?))
                    })?
                    .collect::<rusqlite::Result<Vec<_>>>()
            });
        match messages {
            Ok(messages) => messages
                .into_iter()
                .filter(|(_, text)| {
                    text.as_deref()
                        .is_some_and(super::commands::is_slash_command_message)
                })
                .map(|(id, _)| id)
                .collect(),
            Err(error) => {
                failed = Some(error);
                std::collections::HashSet::new()
            }
        }
    };
    let work =
        super::restart_note::pending(&runs, &provider_turns, &attempts, run, &mut compactions);
    if let Some(error) = failed {
        return Err(error);
    }
    Ok(if work.is_empty() {
        String::new()
    } else {
        super::restart_note::note(&work)
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use tern_server_bridge::RpcError;
    use tern_server_provider::{
        Answer, Opened, ProviderAdapter, Registry, SessionEvent, SessionRuntime,
    };

    use super::*;
    use crate::db::Database;
    use crate::reads::Viewers;
    use crate::settings::Settings;

    fn rpc_failed(message: &str, data: Option<Value>) -> AdapterError {
        let mut error = RpcError::new(RpcError::FAILED, message);
        error.data = data;
        AdapterError::Failed(error)
    }

    #[test]
    fn resume_failure_recovery_classification() {
        assert!(should_recover_resume_failure(&rpc_failed(
            "Failed to resume antigravity provider thread pt-1.",
            Some(json!({
                "_tag": "ProviderAdapterResumeThreadError",
                "driver": "antigravity",
                "providerSessionId": "s-1",
                "providerThreadId": "pt-1",
            })),
        )));
        assert!(!should_recover_resume_failure(&rpc_failed(
            "thread in use",
            Some(json!({
                "_tag": tern_server_provider::error::THREAD_IN_USE,
                "driver": "codex",
                "providerThreadId": "pt-1",
                "detail": "thread in use",
            })),
        )));
        assert!(!should_recover_resume_failure(&rpc_failed(
            "Failed to resume codex provider thread pt-1.",
            Some(json!({
                "_tag": "ProviderAdapterResumeThreadError",
                "outcomeUnknown": true,
            })),
        )));
        assert!(!should_recover_resume_failure(&rpc_failed(
            "Failed to resume codex provider thread pt-1.",
            Some(json!({
                "_tag": "ProviderAdapterResumeThreadError",
                "cause": { "_tag": "CodexAppServerUnresponsiveError", "method": "thread/resume" },
            })),
        )));
        assert!(!should_recover_resume_failure(&rpc_failed(
            "Failed to resume codex provider thread pt-1.",
            Some(json!({
                "_tag": "ProviderAdapterResumeThreadError",
                "cause": { "name": "(CodexAppServerUnresponsiveError)", "message": "timed out" },
            })),
        )));
        assert!(!should_recover_resume_failure(&AdapterError::Failed(
            RpcError::new(RpcError::CANCELLED, "interrupted"),
        )));
        assert!(!should_recover_resume_failure(&AdapterError::Failed(
            RpcError::new(RpcError::INTERNAL, "defect"),
        )));
        assert!(!should_recover_resume_failure(&AdapterError::Closed));
        assert!(!should_recover_resume_failure(&AdapterError::Unavailable(
            "bridge stopped".into(),
        )));
    }

    /// What the next operations fail with, in order; one without an entry succeeds.
    #[derive(Default)]
    struct Faults {
        resumes: Vec<AdapterError>,
        starts: Vec<AdapterError>,
    }

    type Shared<T> = Arc<Mutex<T>>;

    struct FakeSession {
        driver: &'static str,
        id: String,
        opened: Opened,
        faults: Shared<Faults>,
        calls: Shared<Vec<(Operation, Value)>>,
    }

    impl FakeSession {
        /// A native id it has not given before.
        fn new_native_id(&self) -> String {
            let calls = self.calls.lock().unwrap();
            let made = calls
                .iter()
                .filter(|(op, _)| *op == Operation::EnsureThread);
            match made.count() {
                1 => "new-native".to_owned(),
                made => format!("new-native-{made}"),
            }
        }

        fn fault(
            &self,
            faults: impl FnOnce(&mut Faults) -> &mut Vec<AdapterError>,
        ) -> Option<AdapterError> {
            let mut held = self.faults.lock().unwrap();
            let faults = faults(&mut held);
            (!faults.is_empty()).then(|| faults.remove(0))
        }
    }

    impl SessionRuntime for FakeSession {
        fn adapter(&self) -> &'static str {
            "fake"
        }
        fn id(&self) -> &str {
            &self.id
        }
        fn opened(&self) -> &Opened {
            &self.opened
        }
        fn supports(&self, operation: Operation) -> bool {
            operation.required()
        }
        fn run(&self, operation: Operation, input: Value) -> Answer {
            self.calls.lock().unwrap().push((operation, input.clone()));
            match operation {
                Operation::ResumeThread => {
                    let mut thread = input["providerThread"].clone();
                    let resumed = match self.fault(|faults| &mut faults.resumes) {
                        Some(error) => Err(error),
                        // As the adapters of Claude, Codex and the ACP agents do.
                        None if thread["status"] == "error" => Err(rpc_failed(
                            "The native session history is unusable.",
                            Some(json!({ "_tag": "ProviderAdapterResumeThreadError" })),
                        )),
                        None => {
                            thread["providerSessionId"] = json!(self.id);
                            thread["status"] = json!("idle");
                            Ok(thread)
                        }
                    };
                    Box::pin(async move { resumed })
                }
                Operation::EnsureThread => {
                    let native_id = self.new_native_id();
                    let session_id = self.id.clone();
                    let existing = input["existingProviderThread"].clone();
                    let mut thread = existing.as_object().cloned().unwrap_or_default();
                    thread.insert("providerSessionId".into(), json!(session_id));
                    thread.insert(
                        "nativeThreadRef".into(),
                        json!({
                            "driver": self.driver,
                            "nativeId": native_id,
                            "strength": "strong",
                        }),
                    );
                    thread.insert("status".into(), json!("idle"));
                    Box::pin(async move { Ok(Value::Object(thread)) })
                }
                Operation::StartTurn => {
                    let failed = self.fault(|faults| &mut faults.starts);
                    Box::pin(async move { failed.map_or(Ok(Value::Null), Err) })
                }
                Operation::InterruptTurn => Box::pin(async { Ok(Value::Null) }),
                _ => Box::pin(async { Err(AdapterError::Closed) }),
            }
        }
        fn context_window(&self, _: Value) -> Answer {
            Box::pin(async { Ok(json!({ "window": null, "reuse": false })) })
        }
        fn close(&self) -> Answer<()> {
            Box::pin(async { Ok(()) })
        }
    }

    struct FakeAdapter {
        driver: &'static str,
        faults: Shared<Faults>,
        open_inputs: Shared<Vec<Value>>,
        calls: Shared<Vec<(Operation, Value)>>,
    }

    impl ProviderAdapter for FakeAdapter {
        fn name(&self) -> &'static str {
            "fake"
        }
        fn capabilities(&self, _: &str) -> Answer {
            Box::pin(async { Ok(json!({})) })
        }
        fn plan_selection_transition(&self, _: &str, _: Value) -> Answer {
            Box::pin(async { Ok(json!({})) })
        }
        fn open_session(&self, _: &str, input: Value) -> Answer<Arc<dyn SessionRuntime>> {
            self.open_inputs.lock().unwrap().push(input.clone());
            let id = input["providerSessionId"]
                .as_str()
                .unwrap_or("s-1")
                .to_owned();
            let opened = Opened {
                provider_session: json!({
                    "id": id,
                    "driver": self.driver,
                    "providerInstanceId": self.driver,
                    "threadId": input["threadId"],
                    "status": "ready",
                    "capabilities": {},
                    "extensionStatuses": [],
                    "createdAt": "2026-12-06T00:00:00.000Z",
                    "updatedAt": "2026-12-06T00:00:00.000Z",
                    "lastError": null,
                })
                .as_object()
                .unwrap()
                .clone(),
                can_resume_after_restart: true,
                background_tasks_end_with_process: false,
            };
            let runtime: Arc<dyn SessionRuntime> = Arc::new(FakeSession {
                driver: self.driver,
                id,
                opened,
                faults: self.faults.clone(),
                calls: self.calls.clone(),
            });
            Box::pin(async move { Ok(runtime) })
        }
    }

    struct Harness {
        _dir: tempfile::TempDir,
        driver: &'static str,
        db: Arc<Database>,
        turns: Arc<Turns>,
        open_inputs: Shared<Vec<Value>>,
        calls: Shared<Vec<(Operation, Value)>>,
    }

    impl Harness {
        /// Sends the thread another message, whose run starts.
        async fn say(&self, ordinal: i64, text: &str) {
            let driver = self.driver;
            self.db
                .write(|tx| starting_run(tx, driver, ordinal, text))
                .unwrap();
            let run = format!("run-{ordinal}");
            self.turns.start("t-1", &run).await.unwrap();
        }

        /// What the session was asked after its first `from` calls.
        fn asked(&self, from: usize) -> Vec<(Operation, Value)> {
            self.calls.lock().unwrap()[from..].to_vec()
        }

        /// The session reports `event`.
        async fn route(&self, event: Value) {
            let session_id = "s-1".to_owned();
            self.turns
                .route(SessionEvent::Event { session_id, event })
                .await;
        }

        /// Waits until `read` finds what it looks for.
        async fn until<T>(&self, read: impl Fn(&Database) -> Option<T>) -> T {
            let found = async {
                loop {
                    if let Some(found) = read(&self.db) {
                        return found;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                }
            };
            tokio::time::timeout(crate::PATIENCE, found)
                .await
                .expect("what is waited for happens")
        }

        /// Waits until the run settled as failed, and gives its failure.
        async fn failed(&self, run_id: &str) -> Value {
            self.until(|db| {
                let run = db
                    .read(|tx| payload(tx, "runs", "run_id", run_id))
                    .unwrap()
                    .unwrap();
                (run["status"] == "failed").then(|| run["failure"].clone())
            })
            .await
        }
    }

    const AT: &str = "2026-12-06T00:00:00.000Z";

    fn setup(provider_thread_status: &str, resume_error: AdapterError) -> Harness {
        let faults = Faults {
            resumes: vec![resume_error],
            ..Faults::default()
        };
        setup_on("antigravity", provider_thread_status, faults)
    }

    /// A thread of `driver`'s provider that took one message, whose provider thread is stored as
    /// `provider_thread_status`, with a second message starting.
    fn setup_on(driver: &'static str, provider_thread_status: &str, faults: Faults) -> Harness {
        let dir = tempfile::tempdir().unwrap();
        let db = Arc::new(Database::open(dir.path()).unwrap());
        let settings = Settings::open(dir.path().join("settings.json"));
        let viewers = Arc::new(Viewers::default());
        let turns = Turns::new(db.clone(), settings, viewers);
        let open_inputs = Arc::new(Mutex::new(Vec::new()));
        let calls = Arc::new(Mutex::new(Vec::new()));
        let adapter: Arc<dyn ProviderAdapter> = Arc::new(FakeAdapter {
            driver,
            faults: Arc::new(Mutex::new(faults)),
            open_inputs: open_inputs.clone(),
            calls: calls.clone(),
        });
        let registry = Arc::new(Registry::new().route(driver, adapter));
        let (_tx, rx) = tokio::sync::mpsc::channel(1);
        turns.attach(registry, rx);

        let at = AT;
        let thread = json!({
            "createdBy": "user",
            "creationSource": "web",
            "id": "t-1",
            "projectId": "p-1",
            "title": "Moved thread",
            "providerInstanceId": driver,
            "modelSelection": { "instanceId": driver, "model": "default" },
            "runtimeMode": "full-access",
            "interactionMode": "default",
            "branch": null,
            "worktreePath": null,
            "pullRequests": [],
            "activeProviderThreadId": "pt-1",
            "lineage": {
                "parentThreadId": null,
                "relationshipToParent": null,
                "rootThreadId": "t-1",
                "sideChat": true,
            },
            "forkedFrom": null,
            "createdAt": at,
            "updatedAt": at,
            "archivedAt": null,
            "settledOverride": null,
            "settledAt": null,
            "snoozedUntil": null,
            "snoozedAt": null,
            "lastVisitedAt": null,
            "deletedAt": null,
        });
        let provider_thread = json!({
            "id": "pt-1",
            "driver": driver,
            "providerInstanceId": driver,
            "providerSessionId": "s-1",
            "appThreadId": "t-1",
            "ownerNodeId": null,
            "nativeThreadRef": {
                "driver": driver,
                "nativeId": "old-native",
                "strength": "strong",
            },
            "nativeConversationHeadRef": null,
            "status": provider_thread_status,
            "firstRunOrdinal": 1,
            "lastRunOrdinal": 1,
            "handoffIds": [],
            "forkedFrom": null,
            "pendingBackgroundTasks": [],
            "contextUsage": null,
            "nativeMetadata": null,
            "goal": null,
            "createdAt": at,
            "updatedAt": at,
        });
        let prior_run = json!({
            "id": "run-1",
            "threadId": "t-1",
            "ordinal": 1,
            "providerInstanceId": driver,
            "modelSelection": { "instanceId": driver, "model": "default" },
            "providerThreadId": "pt-1",
            "userMessageId": "m-1",
            "rootNodeId": "node-1",
            "activeAttemptId": "att-1",
            "status": "completed",
            "queuePosition": null,
            "requestedAt": at,
            "startedAt": at,
            "completedAt": at,
            "checkpointId": null,
            "contextHandoffId": null,
        });
        let prior_item = json!({
            "id": "item-1",
            "threadId": "t-1",
            "runId": "run-1",
            "nodeId": "node-1",
            "providerThreadId": "pt-1",
            "providerTurnId": null,
            "nativeItemRef": null,
            "parentItemId": null,
            "ordinal": 1,
            "status": "completed",
            "title": null,
            "startedAt": at,
            "completedAt": at,
            "updatedAt": at,
            "type": "user_message",
            "messageId": "m-1",
            "text": "Earlier user prompt",
            "attachments": [],
        });
        let scope = json!({
            "id": "scope-1",
            "threadId": "t-1",
            "cwd": dir.path().display().to_string(),
            "createdAt": at,
            "updatedAt": at,
        });
        db.write(|tx| {
            thread::write(tx, thread.as_object().unwrap())?;
            tx.execute(
                "INSERT INTO orchestration_v2_projection_provider_threads \
                 (provider_thread_id, thread_id, provider, provider_session_id, owner_node_id, \
                  status, updated_at, payload_json, provider_instance_id) \
                 VALUES ('pt-1', 't-1', ?4, 's-1', NULL, ?1, ?2, ?3, ?4)",
                rusqlite::params![
                    provider_thread_status,
                    at,
                    provider_thread.to_string(),
                    driver
                ],
            )?;
            tx.execute(
                "INSERT INTO orchestration_v2_projection_runs \
                 (run_id, thread_id, ordinal, provider, status, requested_at, completed_at, \
                  payload_json, provider_instance_id) \
                 VALUES ('run-1', 't-1', 1, ?3, 'completed', ?1, ?1, ?2, ?3)",
                rusqlite::params![at, prior_run.to_string(), driver],
            )?;
            tx.execute(
                "INSERT INTO orchestration_v2_projection_turn_items \
                 (turn_item_id, thread_id, run_id, node_id, provider_thread_id, provider_turn_id, \
                  parent_item_id, type, status, ordinal, updated_at, payload_json) \
                 VALUES ('item-1', 't-1', 'run-1', 'node-1', 'pt-1', NULL, NULL, \
                         'user_message', 'completed', 1, ?1, ?2)",
                rusqlite::params![at, prior_item.to_string()],
            )?;
            tx.execute(
                "INSERT INTO orchestration_v2_projection_checkpoint_scopes \
                 (scope_id, thread_id, run_id, node_id, provider_thread_id, kind, \
                  ordinal_within_parent, advances_app_run_count, created_at, payload_json) \
                 VALUES ('scope-1', 't-1', 'run-1', 'node-1', 'pt-1', 'root', 0, 1, ?1, ?2)",
                rusqlite::params![at, scope.to_string()],
            )?;
            starting_run(tx, driver, 2, "Follow up message")?;
            Ok::<_, rusqlite::Error>(())
        })
        .unwrap();

        Harness {
            _dir: dir,
            driver,
            db,
            turns,
            open_inputs,
            calls,
        }
    }

    /// The rows a message leaves once its run may start.
    fn starting_run(
        tx: &Transaction<'_>,
        driver: &str,
        ordinal: i64,
        text: &str,
    ) -> rusqlite::Result<()> {
        let at = AT;
        let id = |kind: &str| format!("{kind}-{ordinal}");
        let selection = json!({ "instanceId": driver, "model": "default" });
        let run = json!({
            "id": id("run"),
            "threadId": "t-1",
            "ordinal": ordinal,
            "providerInstanceId": driver,
            "modelSelection": selection,
            "providerThreadId": "pt-1",
            "userMessageId": id("m"),
            "rootNodeId": id("node"),
            "activeAttemptId": id("att"),
            "status": "starting",
            "queuePosition": null,
            "requestedAt": at,
            "startedAt": null,
            "completedAt": null,
            "checkpointId": null,
            "contextHandoffId": null,
        });
        let attempt = json!({
            "id": id("att"),
            "runId": id("run"),
            "attemptOrdinal": 1,
            "rootNodeId": id("node"),
            "providerInstanceId": driver,
            "providerThreadId": "pt-1",
            "providerTurnId": null,
            "reason": "initial",
            "status": "pending",
            "startedAt": null,
            "completedAt": null,
        });
        let root_node = json!({
            "id": id("node"),
            "threadId": "t-1",
            "runId": id("run"),
            "parentNodeId": null,
            "rootNodeId": id("node"),
            "kind": "root",
            "providerInstanceId": driver,
            "providerThreadId": "pt-1",
            "providerTurnId": null,
            "checkpointScopeId": "scope-1",
            "status": "pending",
            "startedAt": null,
            "completedAt": null,
        });
        let message = json!({
            "id": id("m"),
            "threadId": "t-1",
            "role": "user",
            "text": text,
            "attachments": [],
            "createdBy": "user",
            "creationSource": "web",
            "createdAt": at,
            "updatedAt": at,
        });
        tx.execute(
            "INSERT INTO orchestration_v2_projection_runs \
             (run_id, thread_id, ordinal, provider, status, requested_at, completed_at, \
              payload_json, provider_instance_id) \
             VALUES (?1, 't-1', ?2, ?3, 'starting', ?4, NULL, ?5, ?3)",
            rusqlite::params![id("run"), ordinal, driver, at, run.to_string()],
        )?;
        tx.execute(
            "INSERT INTO orchestration_v2_projection_run_attempts \
             (attempt_id, thread_id, run_id, attempt_ordinal, root_node_id, provider, \
              provider_instance_id, provider_thread_id, provider_turn_id, status, payload_json) \
             VALUES (?1, 't-1', ?2, 1, ?3, ?4, ?4, 'pt-1', NULL, 'pending', ?5)",
            rusqlite::params![
                id("att"),
                id("run"),
                id("node"),
                driver,
                attempt.to_string()
            ],
        )?;
        tx.execute(
            "INSERT INTO orchestration_v2_projection_nodes \
             (node_id, thread_id, run_id, parent_node_id, root_node_id, kind, status, \
              provider_thread_id, provider_turn_id, started_at, completed_at, payload_json) \
             VALUES (?1, 't-1', ?2, NULL, ?1, 'root', 'pending', 'pt-1', NULL, NULL, NULL, ?3)",
            rusqlite::params![id("node"), id("run"), root_node.to_string()],
        )?;
        tx.execute(
            "INSERT INTO orchestration_v2_projection_messages \
             (message_id, thread_id, run_id, node_id, role, streaming, created_at, \
              updated_at, payload_json, search_text) \
             VALUES (?1, 't-1', ?2, ?3, 'user', 0, ?4, ?4, ?5, ?6)",
            rusqlite::params![
                id("m"),
                id("run"),
                id("node"),
                at,
                message.to_string(),
                text
            ],
        )?;
        Ok(())
    }

    /// An earlier run's attempt on the native thread `native`, settled as `status`, with the
    /// provider turn it ran when the provider `took` its message.
    fn attempted(
        tx: &Transaction<'_>,
        ordinal: i64,
        native: &str,
        status: &str,
        took: Option<Value>,
    ) -> rusqlite::Result<()> {
        let (attempt, run) = (format!("att-{ordinal}"), format!("run-{ordinal}"));
        let payload = json!({
            "id": attempt,
            "nativeThreadId": native,
            "runId": run,
            "providerThreadId": "pt-1",
            "status": status,
        });
        tx.execute(
            "INSERT INTO orchestration_v2_projection_run_attempts \
             (attempt_id, thread_id, run_id, attempt_ordinal, root_node_id, provider, \
              provider_instance_id, provider_thread_id, provider_turn_id, status, payload_json) \
             VALUES (?1, 't-1', ?2, 1, 'node-1', 'x', 'x', 'pt-1', NULL, ?3, ?4)",
            rusqlite::params![attempt, run, status, payload.to_string()],
        )?;
        let Some(mut turn) = took else {
            return Ok(());
        };
        turn["runAttemptId"] = json!(attempt);
        tx.execute(
            "INSERT INTO orchestration_v2_projection_provider_turns \
             (provider_turn_id, thread_id, provider_thread_id, node_id, run_attempt_id, ordinal, \
              status, started_at, completed_at, payload_json) \
             VALUES (?1, 't-1', 'pt-1', 'node-1', ?2, ?3, ?4, NULL, NULL, ?5)",
            rusqlite::params![
                format!("turn-{ordinal}"),
                attempt,
                ordinal,
                status,
                turn.to_string()
            ],
        )?;
        Ok(())
    }

    fn stored_provider_thread(db: &Database) -> Value {
        db.read(|tx| {
            let raw: String = tx.query_row(
                "SELECT payload_json FROM orchestration_v2_projection_provider_threads \
                 WHERE provider_thread_id = 'pt-1'",
                [],
                |row| row.get(0),
            )?;
            Ok::<_, rusqlite::Error>(serde_json::from_str(&raw).unwrap())
        })
        .unwrap()
    }

    fn stored_run_status(db: &Database) -> String {
        db.read(|tx| {
            tx.query_row(
                "SELECT status FROM orchestration_v2_projection_runs WHERE run_id = 'run-2'",
                [],
                |row| row.get(0),
            )
        })
        .unwrap()
    }

    #[tokio::test]
    async fn resume_failure_recovers_in_fresh_native_session() {
        let harness = setup(
            "idle",
            rpc_failed(
                "Failed to resume antigravity provider thread pt-1.",
                Some(json!({ "_tag": "ProviderAdapterResumeThreadError" })),
            ),
        );

        harness.turns.start("t-1", "run-2").await.unwrap();

        let calls = harness.calls.lock().unwrap().clone();
        assert_eq!(calls[0].0, Operation::ResumeThread);
        assert_eq!(calls[1].0, Operation::EnsureThread);
        assert_eq!(calls[1].1["forceNewNativeThread"], json!(true));
        assert!(calls[1].1["existingProviderThread"]["nativeThreadRef"].is_null());
        assert_eq!(calls[2].0, Operation::StartTurn);
        let prompt = calls[2].1["message"]["text"].as_str().unwrap();
        assert!(
            prompt.contains("Earlier user prompt"),
            "prompt was: {prompt}"
        );
        assert!(prompt.contains("Follow up message"), "prompt was: {prompt}");

        let pt = stored_provider_thread(&harness.db);
        assert_eq!(pt["status"], "active");
        assert_eq!(pt["nativeThreadRef"]["nativeId"], "new-native");
        assert_eq!(stored_run_status(&harness.db), "running");

        let recovered_items: i64 = harness
            .db
            .read(|tx| {
                tx.query_row(
                    "SELECT COUNT(*) FROM orchestration_v2_projection_turn_items \
                     WHERE run_id = 'run-2' AND type = 'handoff'",
                    [],
                    |row| row.get(0),
                )
            })
            .unwrap();
        assert_eq!(recovered_items, 1);
    }

    #[tokio::test]
    async fn broken_provider_thread_on_fresh_session_adopts_fresh_session_without_force_replace() {
        let harness = setup(
            "error",
            rpc_failed(
                "Failed to resume antigravity provider thread pt-1.",
                Some(json!({ "_tag": "ProviderAdapterResumeThreadError" })),
            ),
        );

        harness.turns.start("t-1", "run-2").await.unwrap();

        let open_inputs = harness.open_inputs.lock().unwrap().clone();
        assert!(open_inputs[0].get("initialNativeThreadId").is_none());

        let calls = harness.calls.lock().unwrap().clone();
        assert_eq!(calls[0].0, Operation::ResumeThread);
        assert_eq!(calls[1].0, Operation::EnsureThread);
        assert!(calls[1].1.get("forceNewNativeThread").is_none());
        assert_eq!(calls[2].0, Operation::StartTurn);

        let pt = stored_provider_thread(&harness.db);
        assert_eq!(pt["status"], "active");
        assert_eq!(pt["nativeThreadRef"]["nativeId"], "new-native");
    }

    #[tokio::test]
    async fn broken_provider_thread_on_live_session_ignores_stale_loaded_cache() {
        let harness = setup(
            "error",
            rpc_failed(
                "Failed to resume antigravity provider thread pt-1.",
                Some(json!({ "_tag": "ProviderAdapterResumeThreadError" })),
            ),
        );
        // Pre-populate a live session with the broken thread still recorded in `loaded`.
        let context = harness
            .db
            .read(|tx| read(tx, "t-1", "run-2"))
            .unwrap()
            .unwrap();
        let runtime_policy = json!({
            "runtimeMode": context.thread["runtimeMode"],
            "interactionMode": context.thread["interactionMode"],
            "cwd": context.cwd,
        });
        let session = harness
            .turns
            .session(
                "t-1",
                &context.provider_thread,
                "antigravity",
                &context.run["modelSelection"],
                &runtime_policy,
            )
            .await
            .unwrap();
        session.loaded.lock().unwrap().insert(
            "t-1".into(),
            load_key(
                &context.provider_thread,
                &context.run["modelSelection"],
                &runtime_policy,
            ),
        );

        harness.turns.start("t-1", "run-2").await.unwrap();

        let calls = harness.calls.lock().unwrap().clone();
        assert_eq!(calls[0].0, Operation::ResumeThread);
        assert_eq!(calls[1].0, Operation::EnsureThread);
        assert_eq!(calls[1].1["forceNewNativeThread"], json!(true));
        assert_eq!(calls[2].0, Operation::StartTurn);

        let pt = stored_provider_thread(&harness.db);
        assert_eq!(pt["status"], "active");
        assert_eq!(pt["nativeThreadRef"]["nativeId"], "new-native");
    }

    fn operations(calls: &[(Operation, Value)]) -> Vec<Operation> {
        calls.iter().map(|(operation, _)| *operation).collect()
    }

    /// The turn `calls` started, on a conversation of its own that starts from the thread's
    /// history.
    fn started_anew(calls: &[(Operation, Value)], native: &str, text: &str) {
        let (operation, turn) = calls.last().unwrap();
        assert_eq!(*operation, Operation::StartTurn);
        assert_eq!(
            turn["providerThread"]["nativeThreadRef"]["nativeId"],
            native
        );
        assert_eq!(turn["nativeThreadHasTurns"], false);
        let prompt = turn["message"]["text"].as_str().unwrap();
        assert!(prompt.contains(text), "{prompt}");
        assert_eq!(prompt.matches("Earlier user prompt").count(), 1, "{prompt}");
    }

    #[tokio::test]
    async fn a_thread_a_backup_file_brought_goes_on_from_its_history_on_every_provider() {
        for driver in ["claudeAgent", "codex", "antigravity"] {
            let harness = setup_on(driver, "error", Faults::default());

            harness.turns.start("t-1", "run-2").await.unwrap();

            let opened = harness.open_inputs.lock().unwrap().clone();
            assert!(opened[0].get("initialNativeThreadId").is_none(), "{driver}");
            let calls = harness.asked(0);
            assert_eq!(
                operations(&calls),
                [
                    Operation::ResumeThread,
                    Operation::EnsureThread,
                    Operation::StartTurn
                ],
                "{driver}"
            );
            assert!(calls[1].1["existingProviderThread"]["nativeThreadRef"].is_null());
            started_anew(&calls, "new-native", "Follow up message");
            let thread = stored_provider_thread(&harness.db);
            assert_eq!(thread["status"], "active", "{driver}");
            assert_eq!(thread["nativeThreadRef"]["nativeId"], "new-native");
            let strategy: String = harness
                .db
                .read(|tx| {
                    tx.query_row(
                        "SELECT json_extract(payload_json, '$.strategy') \
                         FROM orchestration_v2_projection_context_handoffs",
                        [],
                        |row| row.get(0),
                    )
                })
                .unwrap();
            assert_eq!(strategy, "full_thread_summary", "{driver}");
        }
    }

    #[tokio::test]
    async fn a_fresh_conversation_whose_first_turn_did_not_start_is_not_resumed() {
        let not_started = rpc_failed(
            "Failed to start the turn.",
            Some(json!({ "_tag": "ProviderAdapterTurnStartError" })),
        );
        let faults = Faults {
            starts: vec![not_started],
            ..Faults::default()
        };
        let harness = setup_on("claudeAgent", "error", faults);
        harness.turns.start("t-1", "run-2").await.unwrap();
        harness.failed("run-2").await;
        assert_eq!(stored_provider_thread(&harness.db)["status"], "error");
        let before = harness.asked(0).len();

        harness.say(3, "Try again").await;

        let calls = harness.asked(before);
        assert_eq!(
            operations(&calls),
            [
                Operation::ResumeThread,
                Operation::EnsureThread,
                Operation::StartTurn
            ]
        );
        started_anew(&calls, "new-native-2", "Try again");
    }

    #[tokio::test]
    async fn a_conversation_claude_code_no_longer_has_is_replaced_by_the_next_message() {
        let lost = rpc_failed(
            "Failed to start the turn.",
            Some(json!({
                "_tag": "ProviderAdapterTurnStartError",
                "cause": { "cause": { "_tag": "ClaudeConversationNotFoundError" } },
            })),
        );
        let faults = Faults {
            starts: vec![lost],
            ..Faults::default()
        };
        let harness = setup_on("claudeAgent", "idle", faults);
        harness.turns.start("t-1", "run-2").await.unwrap();
        harness.failed("run-2").await;
        assert_eq!(
            operations(&harness.asked(0)),
            [Operation::ResumeThread, Operation::StartTurn]
        );

        harness.say(3, "Try again").await;

        started_anew(&harness.asked(2), "new-native", "Try again");
    }

    #[tokio::test]
    async fn a_turn_that_did_not_start_for_another_reason_keeps_its_conversation() {
        let not_started = rpc_failed(
            "Failed to start the turn.",
            Some(json!({ "_tag": "ProviderAdapterTurnStartError" })),
        );
        let faults = Faults {
            starts: vec![not_started],
            ..Faults::default()
        };
        let harness = setup_on("claudeAgent", "idle", faults);
        harness.turns.start("t-1", "run-2").await.unwrap();
        harness.failed("run-2").await;

        harness.say(3, "Try again").await;

        let calls = harness.asked(2);
        assert!(!operations(&calls).contains(&Operation::EnsureThread));
        let thread = &calls.last().unwrap().1["providerThread"];
        assert_eq!(thread["nativeThreadRef"]["nativeId"], "old-native");
    }

    /// The session's refusal of a turn while `turn` runs, for this run's attempt.
    fn still_active(turn: &str, run: &str, attempt: &str) -> AdapterError {
        use tern_server_provider::adapter_error::{previous_turn_active, turn_start};
        let running = tern_server_provider::error::RunningTurn {
            provider_turn_id: turn.into(),
            run_id: run.into(),
            attempt_id: attempt.into(),
        };
        let detail = format!("Claude provider turn {turn} is still active");
        let cause = previous_turn_active("claudeAgent", detail, &running);
        turn_start("claudeAgent", "t-1", "pt-1", "run-2", &cause).into_turn_start_error()
    }

    #[tokio::test]
    async fn a_turn_left_active_after_its_run_ended_is_stopped_and_the_next_one_starts() {
        let faults = Faults {
            starts: vec![still_active("turn-1", "run-1", "att-1")],
            ..Faults::default()
        };
        let harness = setup_on("claudeAgent", "idle", faults);
        harness.turns.start("t-1", "run-2").await.unwrap();

        let calls = harness.asked(0);
        assert_eq!(
            operations(&calls),
            [
                Operation::ResumeThread,
                Operation::StartTurn,
                Operation::InterruptTurn,
                Operation::StartTurn
            ]
        );
        assert_eq!(calls[2].1["providerTurnId"], "turn-1");
        assert_eq!(calls[2].1["requireActiveTurn"], true);
        assert_eq!(calls[3].1, calls[1].1);
        assert_eq!(stored_run_status(&harness.db), "running");

        // The stopped turn reports the thread as its own run left it, once this run has it.
        let mut left = stored_provider_thread(&harness.db);
        left["status"] = json!("idle");
        left["lastRunOrdinal"] = json!(1);
        left["contextUsage"] = json!({ "usedTokens": 7 });
        harness
            .route(json!({
                "type": "provider_thread.updated",
                "driver": "claudeAgent",
                "providerThread": left,
            }))
            .await;
        let kept = harness
            .until(|db| {
                Some(stored_provider_thread(db)).filter(|at| at["contextUsage"].is_object())
            })
            .await;
        assert_eq!(kept["status"], "active");
        assert_eq!(kept["lastRunOrdinal"], 2);
    }

    #[tokio::test]
    async fn a_turn_whose_run_is_under_way_is_not_stopped_for_another() {
        let faults = Faults {
            starts: vec![still_active("turn-2", "run-2", "att-2")],
            ..Faults::default()
        };
        let harness = setup_on("claudeAgent", "idle", faults);
        harness.turns.start("t-1", "run-2").await.unwrap();

        let failure = harness.failed("run-2").await;
        let message = failure["message"].as_str().unwrap();
        assert!(
            message.contains("previous turn is still running"),
            "{message}"
        );
        assert_eq!(
            operations(&harness.asked(0)),
            [Operation::ResumeThread, Operation::StartTurn]
        );
    }

    #[tokio::test]
    async fn a_turn_that_opens_once_stop_has_settled_its_run_is_stopped() {
        let harness = setup_on("claudeAgent", "idle", Faults::default());
        harness.turns.start("t-1", "run-2").await.unwrap();
        // Stop found no provider turn to interrupt, so it settled the run at once.
        harness
            .db
            .write(|tx| {
                tx.execute(
                    "UPDATE orchestration_v2_projection_runs SET status = 'interrupted' \
                     WHERE run_id = 'run-2'",
                    [],
                )
            })
            .unwrap();
        harness
            .route(json!({
                "type": "provider_turn.updated",
                "driver": "claudeAgent",
                "providerTurn": {
                    "id": "turn-2", "providerThreadId": "pt-1", "nodeId": "node-2",
                    "runAttemptId": "att-2", "nativeTurnRef": null, "ordinal": 1,
                    "status": "running", "startedAt": AT, "completedAt": null,
                },
            }))
            .await;
        let (_, input) = harness
            .until(|_| {
                harness
                    .asked(0)
                    .into_iter()
                    .find(|(operation, _)| *operation == Operation::InterruptTurn)
            })
            .await;
        assert_eq!(input["providerTurnId"], "turn-2");
        assert_eq!(input["requireActiveTurn"], true);
        assert_eq!(stored_run_status(&harness.db), "interrupted");
    }

    #[tokio::test]
    async fn only_a_turn_the_provider_took_makes_a_conversation_to_resume() {
        let harness = setup_on("claudeAgent", "idle", Faults::default());
        let has_turns = |native: &str| {
            harness
                .db
                .read(|tx| native_thread_has_turns(tx, "pt-1", Some(native)))
                .unwrap()
        };
        harness
            .db
            .write(|tx| {
                attempted(tx, 3, "never-started", "failed", None)?;
                let dropped = json!({ "promptDropped": true });
                attempted(tx, 4, "dropped", "interrupted", Some(dropped))?;
                attempted(tx, 5, "failed", "failed", Some(json!({})))?;
                attempted(tx, 6, "answered", "completed", Some(json!({})))
            })
            .unwrap();
        assert!(!has_turns("never-started"));
        assert!(!has_turns("dropped"));
        assert!(has_turns("failed"));
        assert!(has_turns("answered"));
    }

    #[tokio::test]
    async fn thread_in_use_resume_failure_does_not_recover() {
        let harness = setup(
            "idle",
            rpc_failed(
                "Native thread is live in another process.",
                Some(json!({ "_tag": tern_server_provider::error::THREAD_IN_USE })),
            ),
        );

        let error = harness.turns.start("t-1", "run-2").await.unwrap_err();
        assert!(error.contains("Native thread is live in another process."));

        let calls = harness.calls.lock().unwrap().clone();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, Operation::ResumeThread);

        let pt = stored_provider_thread(&harness.db);
        assert_eq!(pt["status"], "idle");
        assert_eq!(pt["nativeThreadRef"]["nativeId"], "old-native");
        assert_eq!(stored_run_status(&harness.db), "failed");
    }

    #[tokio::test]
    async fn a_usage_limit_before_the_turn_settles_the_run_as_limited() {
        let failure = json!({
            "class": "usage_limit", "message": "The fake quota ran out.", "code": "QUOTA_EXHAUSTED",
            "retryable": true, "resetAt": "2099-01-01T00:00:00.000Z",
        });
        let harness = setup(
            "idle",
            rpc_failed(
                "Failed to resume antigravity provider thread pt-1.",
                Some(json!({
                    "_tag": "ProviderAdapterResumeThreadError", "providerFailure": failure,
                })),
            ),
        );

        assert!(harness.turns.start("t-1", "run-2").await.is_err());

        // The conversation's own session stays, to go on once the limit resets.
        let calls = harness.calls.lock().unwrap().clone();
        assert_eq!(calls.len(), 1);
        let thread = stored_provider_thread(&harness.db);
        assert_eq!(thread["nativeThreadRef"]["nativeId"], "old-native");
        assert_eq!(stored_run_status(&harness.db), "failed");
        let stored = |sql: &str| -> Value {
            let raw: String = harness
                .db
                .read(|tx| tx.query_row(sql, [], |row| row.get(0)))
                .unwrap();
            serde_json::from_str(&raw).unwrap()
        };
        let run = stored(
            "SELECT payload_json FROM orchestration_v2_projection_runs WHERE run_id = 'run-2'",
        );
        assert_eq!(run["failure"], failure);
        let item = stored(
            "SELECT payload_json FROM orchestration_v2_projection_turn_items \
             WHERE run_id = 'run-2' AND type = 'error'",
        );
        assert_eq!(item["title"], "Usage limit reached");
        assert_eq!(item["failure"], failure);
    }

    #[tokio::test]
    async fn outcome_unknown_resume_failure_does_not_recover() {
        let harness = setup(
            "idle",
            rpc_failed(
                "Failed to resume codex provider thread pt-1.",
                Some(json!({
                    "_tag": "ProviderAdapterResumeThreadError",
                    "outcomeUnknown": true,
                })),
            ),
        );

        let error = harness.turns.start("t-1", "run-2").await.unwrap_err();
        assert!(error.contains("Failed to resume codex provider thread pt-1."));

        let calls = harness.calls.lock().unwrap().clone();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, Operation::ResumeThread);

        let pt = stored_provider_thread(&harness.db);
        assert_eq!(pt["status"], "idle");
        assert_eq!(pt["nativeThreadRef"]["nativeId"], "old-native");
        assert_eq!(stored_run_status(&harness.db), "failed");
    }

    /// The run stayed `running`, or failed as the provider's would and held its queue, while the
    /// agent went on with a turn nobody read.
    #[tokio::test]
    async fn a_panic_over_what_the_agent_reports_ends_the_turn_and_its_session() {
        let message = json!({
            "id": "answer", "threadId": "t-1", "runId": "run-2", "nodeId": "node-2",
            "role": "assistant", "text": "Working", "attachments": [], "streaming": false,
            "createdBy": "agent", "creationSource": "provider", "createdAt": AT, "updatedAt": AT,
        });
        let turn = json!({
            "type": "provider_turn.updated", "driver": "codex", "threadId": "t-1",
            "providerTurn": {
                "id": "turn-2", "providerThreadId": "pt-1", "runAttemptId": "att-2",
                "nodeId": "node-2", "ordinal": 1, "status": "running",
            },
        });
        // A snapshot goes through the batcher, any other event is written alone.
        for event in [
            json!({ "type": "message.updated", "driver": "codex", "message": message }),
            turn.clone(),
        ] {
            let harness = setup_on("codex", "idle", Faults::default());
            harness.turns.start("t-1", "run-2").await.unwrap();
            assert!(harness.turns.live_session("s-1").await.is_some());

            let mut panicking = event;
            panicking["panics"] = json!(true);
            harness.route(panicking).await;
            // The run learns how its snapshots were stored at the next other event.
            harness.route(turn.clone()).await;

            let failure = harness.failed("run-2").await;
            assert_eq!(failure["message"], broken::REPORTING);
            assert_eq!(failure, broken::failure(broken::REPORTING));
            assert!(harness.turns.live_session("s-1").await.is_none());
        }
    }
}
