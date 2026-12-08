//! The `thread-title.generate` effect, ported from `ThreadTitleRegenerationService.execute`.
//!
//! Rust reads what the generation needs (the thread, its project, the messages: the launch's
//! first message for an initial title, the conversation's user and assistant messages for a
//! regeneration) and checks that the request is still the thread's. `tern-server-text-generation`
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
use serde_json::{Value, json};
use tern_server_text_generation::TitleOutcome;

use super::Threads;
use super::decide::{Effect, Event, Plan, Refusal};
use super::launch::commit_internal;
use super::thread::{self, iso};

/// A claimed `thread-title.generate` effect.
pub(crate) struct Job {
    pub effect_id: String,
    pub command_id: String,
    pub thread_id: String,
    pub kind: Value,
}

/// How a generation ended (`Outcome` upstream).
#[derive(Debug, PartialEq)]
pub(crate) enum Outcome {
    Renamed(String),
    Unchanged,
    Failed(String),
}

impl From<TitleOutcome> for Outcome {
    fn from(outcome: TitleOutcome) -> Self {
        match outcome {
            TitleOutcome::Renamed(title) => Self::Renamed(title),
            TitleOutcome::Unchanged => Self::Unchanged,
            TitleOutcome::Failed(message) => Self::Failed(message),
        }
    }
}

/// What `prepare` found.
enum Prepared {
    /// The request is no longer the thread's.
    Stale,
    /// It ends without generating anything.
    Done(Outcome),
    /// What the title is generated from.
    Generate(Value),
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
    let requested = thread
        .get("titleRegeneration")
        .and_then(|regeneration| regeneration.get("requestId"))
        .and_then(Value::as_str);
    Ok((!thread.deleted() && requested == Some(request_id)).then_some(thread))
}

fn prepare(
    transaction: &Transaction<'_>,
    thread_id: &str,
    request_id: &str,
    kind: &Value,
) -> rusqlite::Result<Prepared> {
    let Some(thread) = current(transaction, thread_id, request_id)? else {
        return Ok(Prepared::Stale);
    };
    let project_id = thread.text("projectId").unwrap_or_default().to_owned();
    let project: Option<(String, String)> = transaction
        .prepare_cached(
            "SELECT title, workspace_root FROM projection_projects \
             WHERE project_id = ?1 AND deleted_at IS NULL",
        )?
        .query_row([&project_id], |row| Ok((row.get(0)?, row.get(1)?)))
        .optional()?;
    let Some((project_title, workspace_root)) = project else {
        return Ok(Prepared::Done(Outcome::Failed(
            "This thread's project no longer exists.".to_owned(),
        )));
    };
    let messages: Vec<String> = match kind["messageId"].as_str() {
        Some(message_id) if kind["type"] == "initial" => transaction
            .prepare_cached(
                "SELECT payload_json FROM orchestration_v2_projection_messages \
                 WHERE thread_id = ?1 AND message_id = ?2 \
                 ORDER BY created_at ASC, message_id ASC",
            )?
            .query_map([thread_id, message_id], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?,
        _ => transaction
            .prepare_cached(
                "SELECT payload_json FROM orchestration_v2_projection_messages \
                 WHERE thread_id = ?1 AND role IN ('user', 'assistant') \
                 ORDER BY created_at ASC, message_id ASC",
            )?
            .query_map([thread_id], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?,
    };
    let messages: Vec<Value> = messages
        .iter()
        .filter_map(|message| serde_json::from_str(message).ok())
        .collect();
    let mut input = json!({
        "kind": kind,
        "projectId": project_id,
        "projectTitle": project_title,
        "workspaceRoot": workspace_root,
        "worktreePath": thread.get("worktreePath").cloned().unwrap_or(Value::Null),
        "threadTitle": thread.text("title").unwrap_or_default(),
        "messages": messages,
    });
    if let Some(source) = fork_source(transaction, &thread)? {
        input["forkSource"] = source;
    }
    Ok(Prepared::Generate(input))
}

/// `forkSource`: the messages a fork inherited from its ancestors, oldest first, and the title
/// of the thread it was forked from; `None` for a thread that is no fork, or one whose source is
/// gone.
fn fork_source(
    transaction: &Transaction<'_>,
    thread: &thread::Thread,
) -> rusqlite::Result<Option<Value>> {
    let mut title: Option<Value> = None;
    let mut history: Vec<Vec<Value>> = Vec::new();
    let mut seen = std::collections::HashSet::from([thread.id().to_owned()]);
    let mut current = thread.clone();
    while let Some(forked) = current
        .get("forkedFrom")
        .filter(|forked| {
            forked["type"] == "run"
                && current
                    .get("lineage")
                    .is_none_or(|lineage| lineage["sideChat"] != true)
        })
        .cloned()
    {
        let (Some(parent), Some(run_id)) = (forked["threadId"].as_str(), forked["runId"].as_str())
        else {
            break;
        };
        let (parent, run_id) = (parent.to_owned(), run_id.to_owned());
        if !seen.insert(parent.clone()) {
            break;
        }
        // A deleted source should not cost the fork its title.
        let Some(Ok(source)) = thread::read(transaction, &parent)? else {
            return Ok(None);
        };
        // `forkInheritedRunOrdinals`: a run rewound before the fork was never the fork's.
        let forked_at = current
            .text("createdAt")
            .and_then(thread::parse_millis)
            .unwrap_or(i64::MAX);
        let ordinals: std::collections::HashMap<String, i64> = transaction
            .prepare_cached(
                "SELECT run_id, ordinal, status, json_extract(payload_json, '$.completedAt') \
                 FROM orchestration_v2_projection_runs WHERE thread_id = ?1",
            )?
            .query_map([&parent], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, Option<String>>(3)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?
            .into_iter()
            .filter(|(_, _, status, completed)| {
                !(status == "rolled_back"
                    && completed
                        .as_deref()
                        .and_then(thread::parse_millis)
                        .is_some_and(|at| at < forked_at))
            })
            .map(|(id, ordinal, ..)| (id, ordinal))
            .collect();
        let Some(&fork_ordinal) = ordinals.get(&run_id) else {
            break;
        };
        let imported = source.text("historyOrigin") == Some("v1_import");
        let messages: Vec<String> = transaction
            .prepare_cached(
                "SELECT payload_json FROM orchestration_v2_projection_messages \
                 WHERE thread_id = ?1 AND role IN ('user', 'assistant') \
                 ORDER BY created_at ASC, message_id ASC",
            )?
            .query_map([&parent], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let messages = messages
            .iter()
            .filter_map(|message| serde_json::from_str::<Value>(message).ok())
            .filter(|message| {
                message["streaming"] != true
                    && match message["runId"].as_str() {
                        None => imported,
                        Some(run) => ordinals.get(run).is_some_and(|at| *at <= fork_ordinal),
                    }
            })
            .collect();
        history.push(messages);
        if title.is_none() {
            title = source.get("title").cloned();
        }
        current = source;
    }
    history.reverse();
    Ok(title.map(|title| {
        json!({ "title": title, "messages": history.into_iter().flatten().collect::<Vec<_>>() })
    }))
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
    let Some(mut thread) = current(transaction, thread_id, request_id)? else {
        return Ok(None);
    };
    let now = iso(Timestamp::now().as_millisecond());
    let previous = thread.text("title").map(str::to_owned);
    if let Outcome::Renamed(title) = outcome {
        // The command's title is a `TrimmedNonEmptyString`.
        let title = tern_server_wire::schema::js_trim(title);
        if title.is_empty() {
            return Ok(Some(Err(Refusal::Dispatch(
                "The generated title is empty.".to_owned(),
            ))));
        }
        thread.set("title", json!(title));
        thread.set("titleRenamed", json!(false));
    }
    if regenerate {
        let mut last = serde_json::Map::new();
        let (status, message) = match outcome {
            Outcome::Renamed(_) => ("renamed", None),
            Outcome::Unchanged => ("unchanged", None),
            Outcome::Failed(message) => ("failed", Some(message)),
        };
        last.insert("status".into(), json!(status));
        if let Some(message) = message {
            last.insert("message".into(), json!(message));
        }
        last.insert("requestId".into(), json!(request_id));
        last.insert("completedAt".into(), json!(now));
        thread.set("lastTitleRegeneration", Value::Object(last));
    }
    thread.set("titleRegeneration", Value::Null);
    thread.set("updatedAt", json!(now));
    let Ok(payload) = thread.encode() else {
        return Ok(Some(Err(Refusal::NotApplied(
            "a thread Rust cannot write exactly".to_owned(),
        ))));
    };
    let mut plan = Plan {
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
    };
    let title = thread.text("title").map(str::to_owned);
    if title != previous {
        plan.effects.push(Effect {
            id: format!("effect:{request_id}:title-complete:provider-session.apply-thread-title"),
            request: json!({
                "type": "provider-session.apply-thread-title",
                "title": title,
            }),
        });
    }
    Ok(Some(Ok(plan)))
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
            if let Err(error) = this.run_title(&job).await {
                tracing::warn!(%error, effect = job.effect_id, "an effect failed");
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
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())?;
        let outcome = match prepared {
            Prepared::Stale => None,
            Prepared::Done(outcome) => Some(outcome),
            Prepared::Generate(input) => {
                let settings = self.turns.settings();
                let generation = self.text_generation.clone();
                Some(
                    generation
                        .thread_title(self.turns.as_ref(), &settings, &input)
                        .await
                        .into(),
                )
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
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())
    }
}
