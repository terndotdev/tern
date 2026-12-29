//! The `thread-title.generate` effect, ported from `ThreadTitleRegenerationService.execute`.
//!
//! Rust reads what the generation needs (the thread, its project, the messages: the launch's
//! first message for an initial title, the conversation's user and assistant messages for a
//! regeneration) and checks that the request is still the thread's, as
//! `tern-server-threads-model`'s `threads::titles` decides from the records it reads.
//! `tern-server-text-generation`
//! generates the title with upstream's prompts and retries (Claude and Codex in Rust, other
//! providers through the bridge), and Rust commits the
//! outcome as `thread.title.regeneration.complete` (`<request id>:title-complete`): the new
//! title, the outcome of a regeneration, and the end of `titleRegeneration`. A request another
//! one replaced completes nothing.
//!
//! The generation runs off the effect worker, so the thread's other effects do not wait on a
//! model; its title effects still run one at a time, as upstream's lanes do. A fork, which
//! starts with no messages of its own, is titled from the history it inherited too
//! (`forkSource`).

use std::sync::Arc;

use jiff::Timestamp;
use rusqlite::{OptionalExtension, Transaction};
use serde_json::Value;
use tern_server_text_generation::TitleOutcome;
use tern_server_threads_model::threads::titles::{
    self as decide, Messages, Prepared, Project, Run,
};

use super::Threads;
use super::decide::{Plan, Refusal};
use super::launch::commit_internal;
use super::thread::{self, iso};
use crate::unwind::{caught, unfinished};

pub(crate) use tern_server_threads_model::threads::titles::Outcome;

/// A claimed `thread-title.generate` effect.
pub(crate) struct Job {
    pub effect_id: String,
    pub command_id: String,
    pub thread_id: String,
    pub kind: Value,
}

/// The outcome the generator reported.
fn outcome(outcome: TitleOutcome) -> Outcome {
    match outcome {
        TitleOutcome::Renamed(title) => Outcome::Renamed(title),
        TitleOutcome::Unchanged => Outcome::Unchanged,
        TitleOutcome::Failed(message) => Outcome::Failed(message),
    }
}

/// What a generation reads in the transaction it prepares in.
struct Store<'a, 'b>(&'a Transaction<'b>);

impl decide::Reads for Store<'_, '_> {
    type Error = rusqlite::Error;

    fn thread(&mut self, thread_id: &str) -> rusqlite::Result<Option<thread::Thread>> {
        Ok(thread::read(self.0, thread_id)?.and_then(Result::ok))
    }

    fn project(&mut self, project_id: &str) -> rusqlite::Result<Option<Project>> {
        self.0
            .prepare_cached(
                "SELECT title, workspace_root FROM projection_projects \
                 WHERE project_id = ?1 AND deleted_at IS NULL",
            )?
            .query_row([project_id], |row| {
                Ok(Project {
                    title: row.get(0)?,
                    workspace_root: row.get(1)?,
                })
            })
            .optional()
    }

    fn messages(&mut self, thread_id: &str, which: Messages<'_>) -> rusqlite::Result<Vec<Value>> {
        let messages: Vec<String> = match which {
            Messages::Initial(message_id) => self
                .0
                .prepare_cached(
                    "SELECT payload_json FROM orchestration_v2_projection_messages \
                     WHERE thread_id = ?1 AND message_id = ?2 \
                     ORDER BY created_at ASC, message_id ASC",
                )?
                .query_map([thread_id, message_id], |row| row.get(0))?
                .collect::<rusqlite::Result<_>>()?,
            Messages::Conversation => self
                .0
                .prepare_cached(
                    "SELECT payload_json FROM orchestration_v2_projection_messages \
                     WHERE thread_id = ?1 AND role IN ('user', 'assistant') \
                     ORDER BY created_at ASC, message_id ASC",
                )?
                .query_map([thread_id], |row| row.get(0))?
                .collect::<rusqlite::Result<_>>()?,
        };
        Ok(messages
            .iter()
            .filter_map(|message| serde_json::from_str(message).ok())
            .collect())
    }

    fn runs(&mut self, thread_id: &str) -> rusqlite::Result<Vec<Run>> {
        self.0
            .prepare_cached(
                "SELECT run_id, ordinal, status, json_extract(payload_json, '$.completedAt') \
                 FROM orchestration_v2_projection_runs WHERE thread_id = ?1",
            )?
            .query_map([thread_id], |row| {
                Ok(Run {
                    id: row.get(0)?,
                    ordinal: row.get(1)?,
                    status: row.get(2)?,
                    completed_at: row.get(3)?,
                })
            })?
            .collect()
    }
}

/// The thread's current title request, if it is `request_id`.
fn current(
    transaction: &Transaction<'_>,
    thread_id: &str,
    request_id: &str,
) -> rusqlite::Result<Option<thread::Thread>> {
    let Some(Ok(thread)) = thread::read(transaction, thread_id)? else {
        return Ok(None);
    };
    Ok(decide::is_current(&thread, request_id).then_some(thread))
}

fn prepare(
    transaction: &Transaction<'_>,
    thread_id: &str,
    request_id: &str,
    kind: &Value,
) -> rusqlite::Result<Prepared> {
    decide::prepare(&mut Store(transaction), thread_id, request_id, kind)
}

/// `thread.title.regeneration.complete` as upstream's decider applies it: `None` when the
/// request is no longer the thread's.
fn complete_plan(
    transaction: &Transaction<'_>,
    thread_id: &str,
    request_id: &str,
    regenerate: bool,
    outcome: &Outcome,
) -> rusqlite::Result<Option<Result<Plan, Refusal>>> {
    let Some(thread) = current(transaction, thread_id, request_id)? else {
        return Ok(None);
    };
    let now = iso(Timestamp::now().as_millisecond());
    Ok(Some(decide::complete(
        thread_id, thread, request_id, regenerate, outcome, &now,
    )))
}

/// Commits the outcome. `Err` carries why the effect failed.
pub(crate) fn complete(
    transaction: &Transaction<'_>,
    thread_id: &str,
    request_id: &str,
    regenerate: bool,
    outcome: &Outcome,
) -> rusqlite::Result<Result<(), String>> {
    let Some(plan) = complete_plan(transaction, thread_id, request_id, regenerate, outcome)? else {
        return Ok(Ok(()));
    };
    Ok(commit_internal(
        transaction,
        &format!("{request_id}:title-complete"),
        thread_id,
        "thread.title.regeneration.complete",
        plan,
    )?
    .map(|_| ()))
}

impl Threads {
    /// Runs a claimed `thread-title.generate` in the background, then the thread's effects
    /// again, which its completion may have queued.
    pub(crate) fn generate_title(self: &Arc<Self>, job: Job) {
        let this = self.clone();
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        runtime.spawn(async move {
            let ran = caught(this.run_title(&job)).await;
            if let Err(error) = ran.unwrap_or_else(|panicked| Err(panicked.to_string())) {
                tracing::warn!(%error, effect = job.effect_id, "an effect failed");
                // Left running, it would hold every later title of the thread.
                let (db, effect_id) = (this.db.clone(), job.effect_id.clone());
                let failed = tokio::task::spawn_blocking(move || {
                    db.write(|transaction| super::effects::fail(transaction, &effect_id, &error))
                })
                .await;
                if !matches!(failed, Ok(Ok(()))) {
                    tracing::warn!(effect = job.effect_id, "a failed effect was not recorded");
                }
            }
            this.run_effects_later(&job.thread_id);
        });
    }

    async fn run_title(&self, job: &Job) -> Result<(), String> {
        let db = self.db.clone();
        let (thread_id, request_id, kind) = (
            job.thread_id.clone(),
            job.command_id.clone(),
            job.kind.clone(),
        );
        let prepared = tokio::task::spawn_blocking(move || {
            db.read(|transaction| prepare(transaction, &thread_id, &request_id, &kind))
        })
        .await
        .map_err(unfinished)?
        .map_err(|error| error.to_string())?;
        let outcome = match prepared {
            Prepared::Stale => None,
            Prepared::Done(outcome) => Some(outcome),
            Prepared::Generate(input) => {
                let settings = self.turns.settings();
                let generation = self.text_generation.clone();
                let generated = caught(generation.thread_title(&settings, &input)).await;
                Some(match generated {
                    Ok(title) => outcome(title),
                    Err(panicked) => Outcome::Failed(panicked.to_string()),
                })
            }
        };
        let db = self.db.clone();
        let regenerate = job.kind["type"] == "regenerate";
        let (effect_id, thread_id, request_id) = (
            job.effect_id.clone(),
            job.thread_id.clone(),
            job.command_id.clone(),
        );
        tokio::task::spawn_blocking(move || {
            db.write(|transaction| {
                let completed = match &outcome {
                    None => Ok(()),
                    Some(outcome) => {
                        complete(transaction, &thread_id, &request_id, regenerate, outcome)?
                    }
                };
                match completed {
                    Ok(()) => super::effects::succeed(transaction, &effect_id),
                    Err(error) => {
                        tracing::warn!(effect = effect_id, %error, "an effect failed");
                        super::effects::fail(transaction, &effect_id, &error)
                    }
                }
            })
        })
        .await
        .map_err(unfinished)?
        .map_err(|error| error.to_string())
    }
}
