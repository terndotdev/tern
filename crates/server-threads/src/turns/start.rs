//! `ProviderTurnStartService.start` for a run own mode starts: a user's message on an idle
//! thread. It opens the thread's provider session when none is live and records it
//! (`provider-session.attached`), loads the provider thread (`ensureThread` the first time,
//! `resumeThread` once the session lost it), writes the running transition in one transaction
//! guarded by the run still starting, starts ingesting the session's events, then starts the turn.
//! The effect succeeds once the adapter accepted the turn.

use std::sync::Arc;

use jiff::Timestamp;
use rusqlite::{OptionalExtension, Transaction};
use serde_json::{Map, Value, json};

use super::batch::Batch;
use super::ids;
use super::run::{self, Run};
use super::schemas::{self, PROVIDER_THREAD};
use super::write::{self, Domain, Writer};
use super::{Session, Turns};
use crate::threads::thread::{self, iso};
use tern_server_provider::failure::{
    ProviderFailureInput, make_provider_failure, terminal_failure,
};
use tern_server_provider::{AdapterError, Operation};
use tern_server_wire::schema::js_trim;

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

/// The run's records, when it is still starting.
fn read(
    transaction: &Transaction<'_>,
    thread_id: &str,
    run_id: &str,
) -> rusqlite::Result<Option<Context>> {
    let Some(run) = payload(transaction, "runs", "run_id", run_id)? else {
        return Ok(None);
    };
    if text(&run, "status") != "starting" || text(&run, "threadId") != thread_id {
        return Ok(None);
    }
    let Some(Ok(thread)) = thread::read(transaction, thread_id)? else {
        return Ok(None);
    };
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
    let provider_thread_id = text(&run, "providerThreadId").to_owned();
    let Some(provider_thread) = payload(
        transaction,
        "provider_threads",
        "provider_thread_id",
        &provider_thread_id,
    )?
    else {
        return Ok(None);
    };
    let provider_thread = schemas::provider_thread(&provider_thread).unwrap_or(provider_thread);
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
        .query_row([&provider_thread_id], |row| row.get(0))?;
    let restart_note = super::restart_note::for_turn(transaction, thread_id, &run)?;
    // `manualResume`: a steering restart of the Resume runs the steer instead.
    let manual = run.contains_key("manualContinuationOfRunId")
        && text(&attempt, "reason") != "steering_restart";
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

/// `nativeThreadHasTurns`: whether an earlier run's input already reached this native thread.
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
            "SELECT EXISTS (SELECT 1 FROM orchestration_v2_projection_run_attempts \
             WHERE json_extract(payload_json, '$.providerThreadId') = ?1 \
               AND json_extract(payload_json, '$.nativeThreadId') = ?2 \
               AND status IN ('completed', 'interrupted', 'failed'))",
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
    Ok(current.is_some_and(|(stored, attempt)| {
        stored == status && attempt.as_deref() == Some(attempt_id)
    }))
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

/// `providerThreadLoadKey`: the provider thread as the runtime knows it, with the model and the
/// runtime policy it was loaded with. A turn with another model, mode or folder loads the thread
/// again (`resumeThread`), which hands the adapter the new ones.
fn load_key(
    provider_thread: &Map<String, Value>,
    model_selection: &Value,
    policy: &Value,
) -> String {
    let native = &provider_thread
        .get("nativeThreadRef")
        .unwrap_or(&Value::Null);
    let thread = match (native["driver"].as_str(), native["nativeId"].as_str()) {
        (Some(driver), Some(id)) => format!("{driver}:{id}"),
        _ => text(provider_thread, "id").to_owned(),
    };
    json!([thread, model_selection, policy]).to_string()
}

/// The provider thread a running turn writes: the loaded one with the stored one's identity,
/// in schema order. Fields neither has stay absent.
fn running_provider_thread(
    loaded: &Map<String, Value>,
    stored: &Map<String, Value>,
    context_usage: Value,
    session: &Session,
    run: &Map<String, Value>,
    app_thread_id: &str,
    now: &str,
) -> Map<String, Value> {
    let first = stored
        .get("firstRunOrdinal")
        .filter(|ordinal| !ordinal.is_null())
        .cloned()
        .unwrap_or_else(|| run["ordinal"].clone());
    let overrides: [(&str, Value); 14] = [
        ("contextUsage", context_usage),
        ("id", stored["id"].clone()),
        ("driver", json!(session.driver)),
        ("providerInstanceId", run["providerInstanceId"].clone()),
        ("providerSessionId", json!(session.id)),
        ("appThreadId", json!(app_thread_id)),
        ("ownerNodeId", stored["ownerNodeId"].clone()),
        ("firstRunOrdinal", first),
        ("lastRunOrdinal", run["ordinal"].clone()),
        ("handoffIds", stored["handoffIds"].clone()),
        (
            "forkedFrom",
            loaded
                .get("forkedFrom")
                .filter(|from| !from.is_null())
                .or_else(|| stored.get("forkedFrom"))
                .cloned()
                .unwrap_or_default(),
        ),
        ("status", json!("active")),
        ("createdAt", stored["createdAt"].clone()),
        ("updatedAt", json!(now)),
    ];
    let mut out = Map::new();
    for (key, _) in PROVIDER_THREAD {
        if let Some((_, value)) = overrides.iter().find(|(field, _)| field == key) {
            out.insert((*key).to_owned(), value.clone());
        } else if let Some(value) = loaded.get(*key) {
            out.insert((*key).to_owned(), value.clone());
        }
    }
    out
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
    /// settled as failed.
    pub async fn start(self: &Arc<Self>, thread_id: &str, run_id: &str) -> Result<(), String> {
        let db = self.db.clone();
        let (thread, run) = (thread_id.to_owned(), run_id.to_owned());
        let context = tokio::task::spawn_blocking(move || {
            db.read(|transaction| read(transaction, &thread, &run))
        })
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())?;
        let Some(context) = context else {
            return Ok(());
        };
        match self.start_run(context).await {
            Ok(true) => Ok(()),
            Ok(false) => {
                self.idle_without_turn(thread_id).await;
                Ok(())
            }
            Err(Failure::BeforeRunning(not_started)) => {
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
                let _ = tokio::task::spawn_blocking(move || turns.start_queued(&thread, &options))
                    .await;
                Err(message)
            }
            // The run's stream settles it and lets the session go idle.
            Err(Failure::Running(message)) => Err(message),
            Err(Failure::Settled { failed }) => {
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

    /// A session that was kept for a turn that did not start goes idle again.
    async fn idle_without_turn(self: &Arc<Self>, thread_id: &str) {
        let kept: Vec<_> = self
            .sessions
            .lock()
            .await
            .values()
            .filter(|session| {
                session.thread_id == thread_id
                    && session.busy.load(std::sync::atomic::Ordering::SeqCst)
            })
            .cloned()
            .collect();
        for session in kept {
            self.mark_idle(thread_id, &session);
        }
    }

    /// Starts the run's turn; whether its events are ingested, which settles it.
    async fn start_run(self: &Arc<Self>, context: Context) -> Result<bool, Failure> {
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
        if attachments.is_empty()
            && user_text
                .trim_start_matches(tern_server_wire::schema::is_js_whitespace)
                .starts_with('/')
            && let Some(settle) = self.command_before_start(&context, &user_text).await?
        {
            let failed = settle.status == "failed";
            self.settle_before_start(&thread_id, text(&context.run, "id"), settle)
                .await;
            return Err(Failure::Settled { failed });
        }
        let compact = super::commands::is_compaction(&user_text, &attachments);
        let slash_command = super::commands::is_slash_command_message(&user_text);
        let stores = self.thread_stores(&context.thread).map_err(Failure::from)?;
        let mut runtime_policy = json!({
            "runtimeMode": context.thread["runtimeMode"],
            "interactionMode": context.thread["interactionMode"],
            "cwd": context.cwd,
        });
        if let Some(workspace) = runtime_workspace(&self.checkpoints, &stores).await {
            runtime_policy["workspace"] = workspace;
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
                ordinal_within_scope: (context.run["ordinal"].as_i64().unwrap_or(1) - 1).max(0),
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
        // Opened without the broken native id, a session that was not live starts fresh.
        let opens_fresh_session = broken_native_thread
            && !context.provider_thread["nativeThreadRef"].is_null()
            && opened_fresh;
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
        let native_id = context.provider_thread["nativeThreadRef"]["nativeId"].as_str();
        if compact
            && !session.has_operation(Operation::InjectHistory)
            && pending_handoffs.iter().any(|handoff| {
                let delivery = &handoff["delivery"];
                handoff["strategy"] == "full_thread_summary"
                    && (native_id.is_none()
                        || delivery["nativeThreadId"].as_str() != native_id
                        || delivery["status"] == "pending")
            })
        {
            self.settle_before_start(
                &thread_id,
                text(&context.run, "id"),
                Settle {
                    signal: "empty-compaction",
                    status: "failed",
                    started: true,
                    provider_instance_id: None,
                    item_provider_thread_id: None,
                    item: vec![
                        ("title", json!("Nothing to compact yet")),
                        ("type", json!("compaction")),
                        ("driver", json!(session.driver)),
                        (
                            "summary",
                            json!(
                                "This thread's earlier conversation reaches the agent with your next message. Send a message before compacting."
                            ),
                        ),
                    ],
                    provider_thread_update: true,
                },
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
        let loaded = if let Some((replacement, _)) = &recovery {
            replacement.clone()
        } else if already_loaded {
            context.provider_thread.clone()
        } else if let Some(fork) = &native_fork {
            let forked = session
                .runtime
                .run(
                    Operation::ForkThread,
                    fork.input(&thread_id, &model_selection, &runtime_policy),
                )
                .await
                .map_err(|error| NotStarted::of("fork the provider thread", &error))?;
            forked
                .as_object()
                .cloned()
                .filter(|thread| thread["nativeThreadRef"]["nativeId"].is_string())
                .ok_or_else(|| {
                    Failure::from("Codex returned an invalid forked thread.".to_owned())
                })?
        } else if context.provider_thread["nativeThreadRef"].is_null() {
            let mut input = json!({
                "threadId": thread_id,
                "title": context.thread["title"],
                "modelSelection": model_selection,
                "runtimePolicy": runtime_policy,
                "providerSessionId": session.id,
                "existingProviderThread": context.provider_thread,
            });
            if input["title"].is_null()
                && let Some(input) = input.as_object_mut()
            {
                input.shift_remove("title");
            }
            session
                .runtime
                .run(Operation::EnsureThread, input)
                .await
                .map_err(|error| NotStarted::of("ensure a provider thread", &error))?
                .as_object()
                .cloned()
                .unwrap_or_default()
        } else {
            match session
                .runtime
                .run(
                    Operation::ResumeThread,
                    json!({
                        "providerThread": context.provider_thread,
                        "threadId": thread_id,
                        "modelSelection": model_selection,
                        "runtimePolicy": runtime_policy,
                    }),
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
            }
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
        let carries_pending_context = !pending_handoffs.is_empty()
            || side_chat_handoff.is_some()
            || recovery.is_some()
            || !context.restart_note.is_empty()
            || missed
                .as_ref()
                .is_some_and(|missed| !missed.items.is_empty() || !missed.attachments.is_empty());
        if context.resume
            && !session.has_operation(Operation::ResumeTurn)
            && !carries_pending_context
        {
            self.settle_before_start(
                &thread_id,
                text(&context.run, "id"),
                Settle {
                    signal: "resume-unsupported",
                    status: "failed",
                    started: false,
                    provider_instance_id: None,
                    item_provider_thread_id: None,
                    item: vec![
                        ("title", json!("Native resume is unavailable")),
                        ("type", json!("error")),
                        ("failure", failure(RESUME_UNSUPPORTED)),
                    ],
                    provider_thread_update: false,
                },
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
        let running_thread = running_provider_thread(
            &loaded,
            &context.provider_thread,
            context_usage,
            &session,
            &context.run,
            &thread_id,
            &now,
        );
        let mut running_run = context.run.clone();
        running_run.insert("status".into(), json!("running"));
        if running_run.get("startedAt").is_none_or(Value::is_null) {
            running_run.insert("startedAt".into(), json!(now));
        }
        let native_thread_id = running_thread
            .get("nativeThreadRef")
            .and_then(|reference| reference["nativeId"].as_str())
            .map(str::to_owned);
        let mut running_attempt = Map::new();
        for (key, value) in &context.attempt {
            running_attempt.insert(key.clone(), value.clone());
            if key == "id"
                && let Some(native) = &native_thread_id
            {
                running_attempt.insert("nativeThreadId".into(), json!(native));
            }
        }
        running_attempt.insert("status".into(), json!("running"));
        running_attempt.insert("startedAt".into(), json!(now));
        running_attempt.insert(
            "startedModes".into(),
            json!({
                "runtimeMode": context.thread["runtimeMode"],
                "interactionMode": context.thread["interactionMode"],
            }),
        );
        let mut running_root = context.root_node.clone();
        running_root.insert("status".into(), json!("running"));
        running_root.insert("startedAt".into(), json!(now));

        let run_id = text(&context.run, "id").to_owned();
        let attempt_id = text(&context.attempt, "id").to_owned();
        let root_id = text(&context.root_node, "id").to_owned();
        let run_scoped = |kind: &'static str, payload: &Map<String, Value>| Domain {
            kind,
            thread_id: thread_id.clone(),
            run_id: Some(run_id.clone()),
            node_id: Some(root_id.clone()),
            provider_instance_id: Some(instance_id.clone()),
            occurred_at: now.clone(),
            payload: payload.clone(),
            ..Domain::default()
        };
        let mut events = vec![
            Domain {
                kind: "provider-session.updated",
                thread_id: thread_id.clone(),
                driver: Some(session.driver.clone()),
                provider_instance_id: Some(instance_id.clone()),
                occurred_at: now.clone(),
                payload: session.reported()?,
                ..Domain::default()
            },
            Domain {
                kind: "provider-thread.updated",
                thread_id: thread_id.clone(),
                driver: Some(session.driver.clone()),
                provider_instance_id: Some(instance_id.clone()),
                occurred_at: now.clone(),
                payload: running_thread.clone(),
                ..Domain::default()
            },
            run_scoped("run.updated", &running_run),
            run_scoped("run-attempt.updated", &running_attempt),
            run_scoped("node.updated", &running_root),
        ];
        if let Some(fork) = &native_fork {
            events.insert(
                2,
                run_scoped(
                    "context-transfer.updated",
                    &fork.consumed(&running_thread, &now),
                ),
            );
        }
        // Shown only once the replacement session commits with the running transition.
        if let Some((_, recovered)) = &recovery {
            events.insert(
                2,
                Domain {
                    kind: "turn-item.updated",
                    thread_id: thread_id.clone(),
                    run_id: Some(run_id.clone()),
                    provider_instance_id: Some(instance_id.clone()),
                    occurred_at: now.clone(),
                    payload: recovered.item.clone(),
                    ..Domain::default()
                },
            );
        }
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
        let project_id = text(&context.thread, "projectId").to_owned();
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
        run::execute(
            self.clone(),
            session.clone(),
            run,
            self.streaming_mode(&project_id),
        );

        // The turn starts once the baseline is captured.
        let _ = baseline.await;
        let message = &context.message;
        // `startWithHandoffs`: the handed over conversation rides ahead of the user's text; a
        // command's turn leaves it for the next turn.
        let user_text = with_sender_note(
            provider_message,
            &crate::composer_context::message_for_provider(provider_message),
        );
        let mut prompt = user_text.clone();
        // The note of work a restart cut rides ahead of the message, in the budget too.
        let restart_note = context.restart_note.as_str();
        let budget_text = if restart_note.is_empty() {
            user_text.clone()
        } else {
            format!("{restart_note}\n\n{user_text}")
        };
        let mut delivered_context = String::new();
        let mut delivered = Vec::new();
        let (mut handoffs, delivered_items) = self
            .db
            .read(|transaction| {
                super::handoff::pending(transaction, &thread_id, &context.run, &running_thread)
            })
            .map_err(|error| Failure::Running(error.to_string()))?;
        let mut attachments = attachments;
        // Missed images ride on the prompt, which a native resume does not send.
        let mut carried_missed = false;
        if let Some(missed) = missed {
            if !missed.items.is_empty() {
                let created_at = iso(Timestamp::now().as_millisecond());
                let provider_thread_id_str = text(&context.provider_thread, "id");
                let prepared = super::handoff_budget::prepare_provider_handoff(
                    super::handoff_budget::PrepareInput {
                        thread_id: &thread_id,
                        source_thread_id: None,
                        target_run_id: &run_id,
                        transfer_type: None,
                        transfer_id: None,
                        from_provider_thread_ids: vec![provider_thread_id_str.to_owned()],
                        to_provider_thread_id: provider_thread_id_str,
                        from_provider_instance_id: &instance_id,
                        to_provider_instance_id: &instance_id,
                        covered_from: missed.from,
                        covered_to: missed.to,
                        strategy: "delta_since_target_last_seen",
                        runs: &missed.runs,
                        items: &missed.items,
                        created_at: &created_at,
                    },
                );
                handoffs.push(prepared.handoff);
            }
            // Missed images ride on the prompt, as history delivery is text only.
            if !compact && !slash_command {
                let current: Vec<Value> = attachments
                    .iter()
                    .map(|attachment| attachment["id"].clone())
                    .collect();
                let mut carried: Vec<Value> = missed
                    .attachments
                    .into_iter()
                    .filter(|attachment| !current.contains(&attachment["id"]))
                    .collect();
                carried_missed = !carried.is_empty();
                carried.append(&mut attachments);
                attachments = carried;
            }
        }
        if !handoffs.is_empty() {
            // The native context estimate only counts against a known model window, which the
            // providers own mode runs do not report.
            let delivery = super::handoff_budget::deliver_context_handoffs(
                session.runtime.as_ref(),
                super::handoff_budget::DeliverInput {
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
        let side_chat_context = match &side_chat_handoff {
            Some(handoff) if !compact && !slash_command => text(handoff, "summaryText"),
            _ => "",
        };
        let inline = [delivered_context.as_str(), side_chat_context, restart_note]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n");
        // Pending context or images turn a Resume into a prompted turn, which needs a request.
        let prompted = !inline.is_empty() || carried_missed;
        let resume = context.resume && !prompted;
        if !slash_command {
            let request = if context.resume && prompted && user_text.is_empty() {
                super::manual::RESUME_PROMPT
            } else {
                user_text.as_str()
            };
            prompt = super::handoff::with_inline_context(&inline, request);
        }
        let mut input = json!({
            "appThread": app_thread.map(Value::Object).unwrap_or(Value::Null),
            "threadId": thread_id,
            "runId": run_id,
            "runOrdinal": context.run["ordinal"],
            "providerTurnOrdinal": context.provider_turn_ordinal,
            "nativeThreadHasTurns": native_thread_has_turns,
            "attemptId": attempt_id,
            "rootNodeId": root_id,
            "providerThread": running_thread,
            "message": {
                "messageId": message["id"],
                "text": prompt,
                "attachments": attachments,
                "createdBy": message["createdBy"],
                "creationSource": message["creationSource"],
            },
            "modelSelection": model_selection,
            "runtimePolicy": runtime_policy,
        });
        if prompt != user_text {
            input["inlineContextLength"] =
                json!(prompt.encode_utf16().count() - user_text.encode_utf16().count());
        }
        // A native resume sends no message, only the id of the one that asked for it.
        if resume && let Some(fields) = input.as_object_mut() {
            fields.shift_remove("message");
            fields.insert("messageId".into(), message["id"].clone());
        }
        // `/compact` alone runs the provider's compaction, which a session may not have.
        let operation = if resume {
            Some(Operation::ResumeTurn)
        } else if !compact {
            Some(Operation::StartTurn)
        } else {
            session
                .has_operation(Operation::CompactThread)
                .then_some(Operation::CompactThread)
        };
        let started = match operation {
            // Pending context that ended up delivered natively leaves a resume to the provider.
            Some(Operation::ResumeTurn) if !session.has_operation(Operation::ResumeTurn) => {
                Err(failure(RESUME_UNSUPPORTED))
            }
            Some(operation) => session
                .runtime
                .run(operation, input)
                .await
                .map(|_| ())
                .map_err(|error| described(&error).unwrap_or_else(|| failure(&error.to_string()))),
            None => Err(failure(COMPACTION_UNSUPPORTED)),
        };
        if let Err(failure) = started {
            // The run is running: end it through its stream, as a turn that failed, the failure
            // written when the run settles. The effect that started it succeeded.
            let terminal = json!({
                "type": "turn.terminal",
                "driver": session.driver,
                "status": "failed",
                "providerThreadId": provider_thread_id,
                "providerTurnId": ids::failed_provider_turn(&session.driver, &context.attempt),
                "failureItemOrdinal": context.provider_turn_ordinal * 100 + 1,
                "threadDisposition": "reusable",
                "failure": failure,
                "failureItemPersisted": false,
            });
            session.hub.publish(&terminal);
            return Ok(true);
        }
        // After the provider accepted the turn, the handed over conversation is delivered, and
        // so is the side chat's context it carried.
        if !side_chat_context.is_empty()
            && let Some(handoff) = &side_chat_handoff
            && let Some(native_id) = running_thread["nativeThreadRef"]["nativeId"].as_str()
        {
            let delivery =
                json!({ "nativeThreadId": native_id, "status": "inline", "itemIds": [] });
            delivered.push(Value::Object(schemas::with(
                handoff,
                &[
                    ("toProviderThreadId", running_thread["id"].clone()),
                    ("delivery", delivery),
                ],
                super::handoff_budget::CONTEXT_HANDOFF_FIELDS,
            )));
        }
        self.persist_handoffs(&thread_id, &context.run, &delivered);
        Ok(true)
    }

    /// The side chat's context the run carries (`sideChatHandoff`). A fresh session starts
    /// without it, and a fresh run that no schedule started retires it; a schedule's fresh run is
    /// a side conversation, so the thread's next turn still gets it. `None` when the run stopped
    /// starting before the context was retired.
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
        if context.run.get("freshContext") != Some(&Value::Bool(true)) {
            return Ok(Some(carried.into_iter().next()));
        }
        if carried.is_empty()
            || self
                .db
                .read(|transaction| {
                    super::boundary::is_scheduled_fresh_run(transaction, thread_id, &context.run)
                })
                .map_err(|error| Failure::from(error.to_string()))?
        {
            return Ok(Some(None));
        }
        let updated_at = iso(Timestamp::now().as_millisecond());
        let mut events: Vec<Domain> = carried
            .into_iter()
            .map(|mut handoff| {
                handoff.insert("status".into(), json!("superseded"));
                handoff.insert("updatedAt".into(), json!(updated_at));
                Domain {
                    kind: "context-handoff.updated",
                    thread_id: thread_id.to_owned(),
                    run_id: Some(text(&context.run, "id").to_owned()),
                    provider_instance_id: Some(text(&context.run, "providerInstanceId").to_owned()),
                    occurred_at: updated_at.clone(),
                    payload: handoff,
                    ..Domain::default()
                }
            })
            .collect();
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
        let session_id = held_id.map_or_else(
            || ids::provider_session(instance_id, &thread_id),
            str::to_owned,
        );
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
                .is_ok_and(|capabilities| capabilities["tools"]["supportsBackgroundWait"] == true);
        let prepared = facts.as_ref().and_then(|(project, _, subagent)| {
            self.mcp.prepare(&crate::mcp::Prepare {
                thread_id: &thread_id,
                provider_instance_id: instance_id,
                subagent: *subagent,
                background_wait,
                device: crate::mcp::device_tools(&self.settings(), project.as_deref()),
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
        let mut input = json!({
            "threadId": thread_id,
            "providerSessionId": session_id,
            "modelSelection": model_selection,
            "runtimePolicy": runtime_policy,
        });
        // A session opened again for a thread it served before, once a detach or the idle
        // release closed it, loads the native thread as it opens. The ACP drivers read no
        // `resumeFromSession`, so it is not sent.
        if provider_thread["status"] != "error"
            && let Some(native) = provider_thread["nativeThreadRef"]["nativeId"].as_str()
        {
            input["initialNativeThreadId"] = json!(native);
        }
        let version = &provider_thread["nativeMetadata"]["itemIdentityVersion"];
        if !version.is_null() {
            input["initialProviderItemIdentityVersion"] = version.clone();
        }
        if let (Some(session), Some((project, overrides, _))) = (&prepared, facts) {
            let settings = self.settings.clone();
            let mcp = self.mcp.clone();
            let tools = tokio::task::spawn_blocking(move || {
                let resolved = settings.for_bridge(&settings.current());
                mcp.provider_tools(&resolved, project.as_deref(), overrides.as_ref())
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
        let opened = adapter.open_session(instance_id, input).await;
        let runtime = match opened {
            Ok(opened) => opened,
            Err(error) => {
                self.unroute(&session_id);
                if let Some(credential) = &credential {
                    self.mcp.release(&thread_id, credential);
                }
                return Err(NotStarted::of("open a provider session", &error));
            }
        };
        let provider_session = runtime.opened().provider_session.clone();
        let driver = provider_session
            .get("driver")
            .and_then(Value::as_str)
            .unwrap_or("acpRegistry")
            .to_owned();
        let session = Arc::new(Session {
            id: session_id.clone(),
            thread_id: thread_id.clone(),
            instance_id: instance_id.to_owned(),
            driver: driver.clone(),
            provider_session: std::sync::Mutex::new(provider_session.clone()),
            ends_work_with_process: runtime.opened().background_tasks_end_with_process,
            _agent_guard: self.track_agent(),
            runtime,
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
        let mut attached = [Domain {
            kind: "provider-session.attached",
            thread_id: thread_id.clone(),
            driver: Some(driver),
            provider_instance_id: Some(instance_id.to_owned()),
            occurred_at: now,
            payload: provider_session,
            ..Domain::default()
        }];
        let writer = [Writer {
            command_id: None,
            event_command_id: None,
            provider_session_id: Some(&session_id),
        }];
        self.db
            .write(|transaction| {
                let mut batch = Batch::default();
                write_events(transaction, &mut batch, &mut attached, &writer)?;
                batch.finish(transaction)
            })
            .map_err(|error: rusqlite::Error| error.to_string())?;
        self.mark_busy(&session)?;
        sessions.insert(session_id, session.clone());
        Ok((session, true))
    }

    /// What a thread's MCP session is prepared from: its project, its tool overrides and
    /// whether it is a subagent (`agentAccessSettings`, `prepareMcpSession`).
    async fn mcp_facts(&self, thread_id: &str) -> Option<(Option<String>, Option<Value>, bool)> {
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
        Some((
            thread["projectId"].as_str().map(str::to_owned),
            thread
                .get("toolOverrides")
                .filter(|value| !value.is_null())
                .cloned(),
            thread["lineage"]["relationshipToParent"] == "subagent",
        ))
    }

    /// `settleRunBeforeStart` for a turn that could not start: an error item, then the run, its
    /// attempt and its root node failed, if the run is still starting.
    async fn settle_start_failure(&self, thread_id: &str, run_id: &str, not_started: NotStarted) {
        let failure = not_started.failure.unwrap_or_else(|| {
            json!({
                "class": "unknown", "message": not_started.message, "code": null, "retryable": null,
            })
        });
        let title = if failure["class"] == "usage_limit" {
            "Usage limit reached"
        } else {
            "Turn failed to start"
        };
        self.settle_before_start(
            thread_id,
            run_id,
            Settle {
                signal: "provider-turn-start-failure",
                status: "failed",
                started: false,
                provider_instance_id: None,
                item_provider_thread_id: None,
                item: vec![
                    ("title", json!(title)),
                    ("type", json!("error")),
                    ("failure", failure),
                ],
                provider_thread_update: false,
            },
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
                let Some(context) = read(transaction, &thread_id, &run_id)? else {
                    return Ok::<_, rusqlite::Error>(());
                };
                let now = iso(Timestamp::now().as_millisecond());
                let ordinal: i64 = transaction
                    .prepare_cached(
                        "SELECT COALESCE(MAX(json_extract(payload_json, '$.ordinal')), 0) + 1 \
                         FROM orchestration_v2_projection_turn_items WHERE run_id = ?1",
                    )?
                    .query_row([&run_id], |row| row.get(0))?;
                let root_id = text(&context.root_node, "id").to_owned();
                let mut item = vec![
                    ("id", json!(ids::run_signal_item(&run_id, settle.signal))),
                    ("threadId", json!(thread_id)),
                    ("runId", json!(run_id)),
                    ("nodeId", json!(root_id)),
                    (
                        "providerThreadId",
                        settle
                            .item_provider_thread_id
                            .clone()
                            .map_or_else(|| context.run["providerThreadId"].clone(), Value::from),
                    ),
                    ("providerTurnId", Value::Null),
                    ("nativeItemRef", Value::Null),
                    ("parentItemId", Value::Null),
                    ("ordinal", json!(ordinal)),
                    ("status", json!(settle.status)),
                    ("startedAt", json!(now)),
                    ("completedAt", json!(now)),
                    ("updatedAt", json!(now)),
                ];
                // The item's own fields follow, its title where upstream's spread puts it.
                for (key, value) in &settle.item {
                    if *key == "title" {
                        item.insert(10, (key, value.clone()));
                    } else {
                        item.push((key, value.clone()));
                    }
                }
                let mut item = schemas::ordered(&item);
                let settled = |mut payload: Map<String, Value>| {
                    payload.insert("status".into(), json!(settle.status));
                    if settle.started {
                        payload.insert("startedAt".into(), json!(now));
                    }
                    payload.insert("completedAt".into(), json!(now));
                    payload
                };
                let instance = settle.provider_instance_id.clone().or_else(|| {
                    context.run["providerInstanceId"]
                        .as_str()
                        .map(str::to_owned)
                });
                let event = |kind: &'static str, payload: Map<String, Value>| Domain {
                    kind,
                    thread_id: thread_id.clone(),
                    run_id: Some(run_id.clone()),
                    node_id: Some(root_id.clone()),
                    provider_instance_id: instance.clone(),
                    occurred_at: now.clone(),
                    payload,
                    ..Domain::default()
                };
                let mut run = settled(context.run.clone());
                if settle.status == "failed" {
                    let failure = if item.get("type").and_then(Value::as_str) == Some("compaction")
                    {
                        make_provider_failure(&ProviderFailureInput {
                            class: Some("validation_error"),
                            message: item.get("summary").and_then(Value::as_str),
                            ..ProviderFailureInput::default()
                        })
                    } else {
                        let failure = terminal_failure(item.get("failure").unwrap_or(&Value::Null))
                            .into_owned();
                        item.insert("failure".into(), failure.clone());
                        failure
                    };
                    run.insert("failure".into(), failure);
                }
                let mut events = vec![
                    event("turn-item.updated", item),
                    event("run.updated", run),
                    event("run-attempt.updated", settled(context.attempt.clone())),
                    event("node.updated", settled(context.root_node.clone())),
                ];
                if settle.provider_thread_update {
                    let mut thread = context.provider_thread.clone();
                    let status = if thread.get("status") == Some(&json!("error")) {
                        "error"
                    } else if thread.get("nativeThreadRef").is_none_or(Value::is_null) {
                        "not_loaded"
                    } else {
                        "idle"
                    };
                    thread.insert("status".into(), json!(status));
                    thread.insert("updatedAt".into(), json!(now));
                    events.push(event("provider-thread.updated", thread));
                }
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

/// The failure the adapter described for a turn that did not start.
fn described(error: &AdapterError) -> Option<Value> {
    let failure = error.data()?.get("providerFailure")?;
    failure.is_object().then(|| failure.clone())
}

/// Whether a failed `ResumeThread` should recover in a fresh native session instead of failing the
/// turn. A reached usage limit (`providerFailure`), another process owning the native thread (`ProviderAdapterThreadInUseError`), an
/// unresponsive provider whose outcome is unknown (`outcomeUnknown`), a cancelled call, or a lost
/// adapter must not replace the session or mark the native thread broken.
fn should_recover_resume_failure(error: &AdapterError) -> bool {
    let AdapterError::Failed(failure) = error else {
        return false;
    };
    if failure.code != tern_server_bridge::RpcError::FAILED {
        return false;
    }
    if error.tag() == Some(tern_server_provider::error::THREAD_IN_USE) {
        return false;
    }
    // A fresh session would meet the same limit, and leave the conversation's own behind.
    if described(error).is_some_and(|failure| failure["class"] == "usage_limit") {
        return false;
    }
    !error.data().is_some_and(outcome_unknown)
}

/// `outcomeUnknown`: the provider may have acted on a request it never answered, so a replacement
/// session would split the conversation.
fn outcome_unknown(value: &Value) -> bool {
    if value.get("outcomeUnknown") == Some(&Value::Bool(true)) {
        return true;
    }
    if value.get("_tag").and_then(Value::as_str) == Some("CodexAppServerUnresponsiveError") {
        return true;
    }
    if value
        .get("name")
        .and_then(Value::as_str)
        .is_some_and(|name| {
            name == "CodexAppServerUnresponsiveError" || name == "(CodexAppServerUnresponsiveError)"
        })
    {
        return true;
    }
    value.get("cause").is_some_and(outcome_unknown)
}

/// `ProviderResumeUnsupportedError`.
const RESUME_UNSUPPORTED: &str =
    "This provider cannot resume without a new message. Send a message to continue.";

/// `ProviderCompactionUnsupportedError`.
const COMPACTION_UNSUPPORTED: &str =
    "This provider does not support /compact. Start a new thread to continue with a fresh context.";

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

/// The native thread an account command targets: the provider thread of the latest earlier run
/// with a native conversation, else the thread's active one, else the run's; and its instance.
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
    let previous: Option<String> = transaction
        .prepare_cached(
            "SELECT json_extract(payload_json, '$.providerThreadId') \
             FROM orchestration_v2_projection_runs WHERE thread_id = ?1 AND ordinal < ?2 \
             ORDER BY ordinal DESC",
        )?
        .query_map(rusqlite::params![thread_id, ordinal], |row| {
            row.get::<_, Option<String>>(0)
        })?
        .filter_map(Result::ok)
        .flatten()
        .find(|id| native.iter().any(|(native_id, _)| native_id == id));
    let wanted = previous
        .or_else(|| {
            context.thread["activeProviderThreadId"]
                .as_str()
                .map(str::to_owned)
        })
        .unwrap_or_else(|| text(&context.provider_thread, "id").to_owned());
    Ok(native
        .into_iter()
        .find(|(id, _)| *id == wanted)
        .map_or((None, None), |(id, instance)| (Some(id), Some(instance))))
}

impl Turns {
    /// What the server does itself with a turn whose message opens with `/`, before it starts: an
    /// empty thread's `/compact` fails, and a provider's sign-out command signs it out
    /// (`tryHandlePromptCommand`). `None` when the provider takes the command.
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
        let native_id = |thread: &Map<String, Value>| {
            thread
                .get("nativeThreadRef")
                .and_then(|reference| reference.get("nativeId"))
                .and_then(Value::as_str)
                .map(str::to_owned)
        };
        let thread_id = text(&context.thread, "id");
        let (measured, earlier_selection) = self
            .db
            .read(|transaction| measured_usage(transaction, thread_id, stored, &context.run))
            .map_err(|error| error.to_string())?;
        let thread_usage = [loaded.get("contextUsage"), stored.get("contextUsage")]
            .into_iter()
            .flatten()
            .find(|usage| !usage.is_null())
            .cloned();
        let previous_selection = measured
            .as_ref()
            .map(|(_, selection)| selection.clone())
            .or(earlier_selection);
        let previous_usage = match (measured, thread_usage) {
            (Some((usage, _)), thread_usage) => {
                let mut merged = match thread_usage {
                    Some(Value::Object(thread_usage)) => thread_usage,
                    _ => Map::new(),
                };
                merged.extend(usage);
                Some(Value::Object(merged))
            }
            (None, thread_usage) => thread_usage,
        };
        let Some(previous_usage) =
            previous_usage.filter(|_| native_id(loaded) == native_id(stored))
        else {
            return Ok(Value::Null);
        };
        let selection = &context.run["modelSelection"];
        let Some(previous_selection) = previous_selection
            .filter(|previous| !super::selection::selections_equal(previous, selection))
        else {
            return Ok(previous_usage);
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
        let reported = previous_usage["maxTokens"]
            .as_f64()
            .filter(|max| *max > 0.0)
            .map(|_| previous_usage["maxTokens"].clone());
        let max_tokens = if answer["reuse"] == true {
            reported
        } else {
            Some(answer["window"].clone())
                .filter(|window| !window.is_null())
                .or(reported)
        };
        let mut usage = json!({ "usedTokens": previous_usage["usedTokens"] });
        if let Some(max_tokens) = max_tokens {
            usage["maxTokens"] = max_tokens;
        }
        Ok(usage)
    }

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
        let settle = |signal, status, item| Settle {
            signal,
            status,
            started: true,
            provider_instance_id: Some(instance.clone()),
            item_provider_thread_id: Some(
                native_thread
                    .clone()
                    .unwrap_or_else(|| text(&context.provider_thread, "id").to_owned()),
            ),
            item,
            provider_thread_update: true,
        };
        let failure = |title: &str, class: &str, message: &str| {
            vec![
                ("title", json!(title)),
                ("type", json!("error")),
                (
                    "failure",
                    json!({ "class": class, "message": message, "code": null, "retryable": null }),
                ),
            ]
        };
        if super::commands::is_compaction(user_text, &[]) && !conversation {
            return Ok(Some(settle(
                "empty-compaction",
                "failed",
                failure(
                    "Cannot compact an empty thread",
                    "validation_error",
                    "Start a conversation before compacting this thread.",
                ),
            )));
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
                        sent_by_person: message["createdBy"] == "user"
                            && message.get("scheduledTaskId").is_none(),
                    })
                    .await
            }
            None => Ok(false),
        };
        if let Err(detail) = &handled {
            return Ok(Some(settle(
                "provider-sign-out",
                "failed",
                failure("Provider sign-out failed", "permission_error", detail),
            )));
        }
        if handled == Ok(true) {
            return Ok(Some(settle(
                "provider-sign-out",
                "completed",
                vec![
                    ("title", json!("Provider signed out")),
                    ("type", json!("command_execution")),
                    ("input", json!(js_trim(user_text))),
                    ("output", json!("Provider signed out")),
                    ("exitCode", json!(0)),
                ],
            )));
        }
        Ok(None)
    }
}

/// How `settle_before_start` settles a run.
struct Settle {
    signal: &'static str,
    status: &'static str,
    /// The run, attempt and node get `startedAt`.
    started: bool,
    provider_instance_id: Option<String>,
    item_provider_thread_id: Option<String>,
    /// The item's type and its own fields.
    item: Vec<(&'static str, Value)>,
    provider_thread_update: bool,
}

/// How a start failed: before the running transition, which settles the run here, or after,
/// which its stream settles.
pub(super) enum Failure {
    BeforeRunning(NotStarted),
    Running(String),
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
            failure: described(error),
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

/// `LEADING_COMMAND`: a slash command or a skill mention such as `$deploy`, which providers read
/// from the start of a prompt.
#[expect(
    clippy::expect_used,
    reason = "this fixed pattern uses supported character classes and has balanced groups"
)]
static LEADING_COMMAND: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
    regex::Regex::new(r"^\s*(?:/|\p{Sc}[a-zA-Z0-9:_-]*[a-zA-Z])").expect("a valid pattern")
});

/// `withMessageSenderNote`: a message an agent or a scheduled task sent tells the model who sent
/// it, in a line before its text. Upstream's lines name its product; tern's name none.
pub(super) fn with_sender_note(message: &Map<String, Value>, text: &str) -> String {
    let field = |key: &str| message.get(key).and_then(Value::as_str);
    let agent = field("createdBy") == Some("agent");
    let quoted = |id: &str| serde_json::to_string(id).unwrap_or_default();
    let linked_sender = message.get("linkedSender").and_then(Value::as_object);
    let note = if agent
        && let Some(linked) = linked_sender
        && let (Some(sender), Some(env_id)) = (
            linked.get("threadId").and_then(Value::as_str),
            linked.get("environmentId").and_then(Value::as_str),
        ) {
        format!(
            "[The agent in thread {} on linked environment {} sent this message, not the user.]",
            quoted(sender),
            quoted(env_id),
        )
    } else {
        match (agent, field("senderThreadId"), field("scheduledTaskId")) {
            (true, Some(sender), _) => format!(
                "[The agent in thread {} sent this message, not the user.]",
                quoted(sender)
            ),
            (_, _, Some(task)) => format!(
                "[Scheduled task {} sent this prompt, not the user typing in this chat.]",
                quoted(task)
            ),
            (true, None, None) if field("creationSource") == Some("mcp") => {
                "[This message came through the app's tools, not from the user typing in this chat.]"
                    .to_owned()
            }
            _ => return text.to_owned(),
        }
    };
    if LEADING_COMMAND.is_match(text) {
        return text.to_owned();
    }
    if text.is_empty() {
        note
    } else {
        format!("{note}\n\n{text}")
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
            let mut latest: Option<(String, Map<String, Value>, Value)> = None;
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
            let rows = statement.query_map(
                rusqlite::params![thread_id, provider_thread_id, native_id],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
            )?;
            for row in rows {
                let (usage, run) = row?;
                let (Ok(usage), Ok(run)) = (
                    serde_json::from_str::<Value>(&usage),
                    serde_json::from_str::<Value>(&run),
                ) else {
                    continue;
                };
                let reported_at = usage["updatedAt"].as_str().unwrap_or_default().to_owned();
                if latest
                    .as_ref()
                    .is_some_and(|(latest, _, _)| latest.as_str() >= reported_at.as_str())
                {
                    continue;
                }
                let mut measured = Map::new();
                measured.insert("usedTokens".into(), usage["usedTokens"].clone());
                if usage["maxTokens"].as_f64().is_some_and(|max| max > 0.0) {
                    measured.insert("maxTokens".into(), usage["maxTokens"].clone());
                }
                latest = Some((reported_at, measured, run["modelSelection"].clone()));
            }
            latest.map(|(_, usage, selection)| (usage, selection))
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

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use tern_server_bridge::RpcError;
    use tern_server_provider::{Answer, Opened, ProviderAdapter, Registry, SessionRuntime};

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

    struct FakeSession {
        id: String,
        opened: Opened,
        resume_error: AdapterError,
        new_native_id: String,
        calls: Arc<Mutex<Vec<(Operation, Value)>>>,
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
                    let error = self.resume_error.clone();
                    Box::pin(async move { Err(error) })
                }
                Operation::EnsureThread => {
                    let native_id = self.new_native_id.clone();
                    let session_id = self.id.clone();
                    let existing = input["existingProviderThread"].clone();
                    let mut thread = existing.as_object().cloned().unwrap_or_default();
                    thread.insert("providerSessionId".into(), json!(session_id));
                    thread.insert(
                        "nativeThreadRef".into(),
                        json!({
                            "driver": "antigravity",
                            "nativeId": native_id,
                            "strength": "strong",
                        }),
                    );
                    thread.insert("status".into(), json!("idle"));
                    Box::pin(async move { Ok(Value::Object(thread)) })
                }
                Operation::StartTurn => Box::pin(async { Ok(Value::Null) }),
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
        resume_error: AdapterError,
        new_native_id: String,
        open_inputs: Arc<Mutex<Vec<Value>>>,
        calls: Arc<Mutex<Vec<(Operation, Value)>>>,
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
                    "driver": "antigravity",
                    "providerInstanceId": "antigravity",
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
                id,
                opened,
                resume_error: self.resume_error.clone(),
                new_native_id: self.new_native_id.clone(),
                calls: self.calls.clone(),
            });
            Box::pin(async move { Ok(runtime) })
        }
    }

    struct Harness {
        _dir: tempfile::TempDir,
        db: Arc<Database>,
        turns: Arc<Turns>,
        open_inputs: Arc<Mutex<Vec<Value>>>,
        calls: Arc<Mutex<Vec<(Operation, Value)>>>,
    }

    fn setup(provider_thread_status: &str, resume_error: AdapterError) -> Harness {
        let dir = tempfile::tempdir().unwrap();
        let db = Arc::new(Database::open(dir.path()).unwrap());
        let settings = Settings::open(dir.path().join("settings.json"));
        let viewers = Arc::new(Viewers::default());
        let turns = Turns::new(db.clone(), settings, viewers);
        let open_inputs = Arc::new(Mutex::new(Vec::new()));
        let calls = Arc::new(Mutex::new(Vec::new()));
        let adapter: Arc<dyn ProviderAdapter> = Arc::new(FakeAdapter {
            resume_error,
            new_native_id: "new-native".into(),
            open_inputs: open_inputs.clone(),
            calls: calls.clone(),
        });
        let registry = Arc::new(Registry::new().route("antigravity", adapter));
        let (_tx, rx) = tokio::sync::mpsc::channel(1);
        turns.attach(registry, rx);

        let at = "2026-12-06T00:00:00.000Z";
        let thread = json!({
            "createdBy": "user",
            "creationSource": "web",
            "id": "t-1",
            "projectId": "p-1",
            "title": "Antigravity thread",
            "providerInstanceId": "antigravity",
            "modelSelection": { "instanceId": "antigravity", "model": "default" },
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
            "driver": "antigravity",
            "providerInstanceId": "antigravity",
            "providerSessionId": "s-1",
            "appThreadId": "t-1",
            "ownerNodeId": null,
            "nativeThreadRef": {
                "driver": "antigravity",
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
            "providerInstanceId": "antigravity",
            "modelSelection": { "instanceId": "antigravity", "model": "default" },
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
        let starting_run = json!({
            "id": "run-2",
            "threadId": "t-1",
            "ordinal": 2,
            "providerInstanceId": "antigravity",
            "modelSelection": { "instanceId": "antigravity", "model": "default" },
            "providerThreadId": "pt-1",
            "userMessageId": "m-2",
            "rootNodeId": "node-2",
            "activeAttemptId": "att-2",
            "status": "starting",
            "queuePosition": null,
            "requestedAt": at,
            "startedAt": null,
            "completedAt": null,
            "checkpointId": null,
            "contextHandoffId": null,
        });
        let attempt = json!({
            "id": "att-2",
            "runId": "run-2",
            "attemptOrdinal": 1,
            "rootNodeId": "node-2",
            "providerInstanceId": "antigravity",
            "providerThreadId": "pt-1",
            "providerTurnId": null,
            "reason": "initial",
            "status": "pending",
            "startedAt": null,
            "completedAt": null,
        });
        let root_node = json!({
            "id": "node-2",
            "threadId": "t-1",
            "runId": "run-2",
            "parentNodeId": null,
            "rootNodeId": "node-2",
            "kind": "root",
            "providerInstanceId": "antigravity",
            "providerThreadId": "pt-1",
            "providerTurnId": null,
            "checkpointScopeId": "scope-1",
            "status": "pending",
            "startedAt": null,
            "completedAt": null,
        });
        let scope = json!({
            "id": "scope-1",
            "threadId": "t-1",
            "cwd": dir.path().display().to_string(),
            "createdAt": at,
            "updatedAt": at,
        });
        let message = json!({
            "id": "m-2",
            "threadId": "t-1",
            "role": "user",
            "text": "Follow up message",
            "attachments": [],
            "createdBy": "user",
            "creationSource": "web",
            "createdAt": at,
            "updatedAt": at,
        });
        db.write(|tx| {
            thread::write(tx, thread.as_object().unwrap())?;
            tx.execute(
                "INSERT INTO orchestration_v2_projection_provider_threads \
                 (provider_thread_id, thread_id, provider, provider_session_id, owner_node_id, \
                  status, updated_at, payload_json, provider_instance_id) \
                 VALUES ('pt-1', 't-1', 'antigravity', 's-1', NULL, ?1, ?2, ?3, 'antigravity')",
                rusqlite::params![provider_thread_status, at, provider_thread.to_string()],
            )?;
            tx.execute(
                "INSERT INTO orchestration_v2_projection_runs \
                 (run_id, thread_id, ordinal, provider, status, requested_at, completed_at, \
                  payload_json, provider_instance_id) \
                 VALUES ('run-1', 't-1', 1, 'antigravity', 'completed', ?1, ?1, ?2, 'antigravity')",
                rusqlite::params![at, prior_run.to_string()],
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
                "INSERT INTO orchestration_v2_projection_runs \
                 (run_id, thread_id, ordinal, provider, status, requested_at, completed_at, \
                  payload_json, provider_instance_id) \
                 VALUES ('run-2', 't-1', 2, 'antigravity', 'starting', ?1, NULL, ?2, 'antigravity')",
                rusqlite::params![at, starting_run.to_string()],
            )?;
            tx.execute(
                "INSERT INTO orchestration_v2_projection_run_attempts \
                 (attempt_id, thread_id, run_id, attempt_ordinal, root_node_id, provider, \
                  provider_instance_id, provider_thread_id, provider_turn_id, status, payload_json) \
                 VALUES ('att-2', 't-1', 'run-2', 1, 'node-2', 'antigravity', 'antigravity', \
                         'pt-1', NULL, 'pending', ?1)",
                [attempt.to_string()],
            )?;
            tx.execute(
                "INSERT INTO orchestration_v2_projection_nodes \
                 (node_id, thread_id, run_id, parent_node_id, root_node_id, kind, status, \
                  provider_thread_id, provider_turn_id, started_at, completed_at, payload_json) \
                 VALUES ('node-2', 't-1', 'run-2', NULL, 'node-2', 'root', 'pending', \
                         'pt-1', NULL, NULL, NULL, ?1)",
                [root_node.to_string()],
            )?;
            tx.execute(
                "INSERT INTO orchestration_v2_projection_checkpoint_scopes \
                 (scope_id, thread_id, run_id, node_id, provider_thread_id, kind, \
                  ordinal_within_parent, advances_app_run_count, created_at, payload_json) \
                 VALUES ('scope-1', 't-1', 'run-1', 'node-1', 'pt-1', 'root', 0, 1, ?1, ?2)",
                rusqlite::params![at, scope.to_string()],
            )?;
            tx.execute(
                "INSERT INTO orchestration_v2_projection_messages \
                 (message_id, thread_id, run_id, node_id, role, streaming, created_at, \
                  updated_at, payload_json, search_text) \
                 VALUES ('m-2', 't-1', 'run-2', 'node-2', 'user', 0, ?1, ?1, ?2, \
                         'Follow up message')",
                rusqlite::params![at, message.to_string()],
            )?;
            Ok::<_, rusqlite::Error>(())
        })
        .unwrap();

        Harness {
            _dir: dir,
            db,
            turns,
            open_inputs,
            calls,
        }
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
}
