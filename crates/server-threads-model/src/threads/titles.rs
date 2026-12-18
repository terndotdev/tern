//! What the `thread-title.generate` effect decides, ported from
//! `ThreadTitleRegenerationService.execute`: whether its request is still the thread's, what the
//! title is generated from (the thread, its project and its messages: the launch's first message
//! for an initial title, the conversation's user and assistant messages for a regeneration, and
//! for a fork the history it inherited, `forkSource`), and what
//! `thread.title.regeneration.complete` writes of the outcome.
//!
//! `tern-server-threads` reads the records through `Reads`, generates the title and commits the
//! plan `complete` decides.

use std::collections::{HashMap, HashSet};

use serde_json::{Map, Value, json};
use tern_server_projection_model::thread::Thread;
use tern_server_wire::schema::js_trim;
use tern_server_wire::time::parse_millis;

use super::plan::{Effect, Event, Plan, Refusal};
use crate::turns::fork::fork_parent;

/// How a generation ended (`Outcome` upstream).
#[derive(Debug, PartialEq)]
pub enum Outcome {
    Renamed(String),
    Unchanged,
    Failed(String),
}

/// What `prepare` found.
#[derive(Debug, PartialEq)]
pub enum Prepared {
    /// The request is no longer the thread's.
    Stale,
    /// It ends without generating anything.
    Done(Outcome),
    /// What the title is generated from.
    Generate(Value),
}

/// The live project a thread belongs to.
#[derive(Debug, Clone, PartialEq)]
pub struct Project {
    pub title: String,
    pub workspace_root: String,
}

/// The messages a generation reads of a thread.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Messages<'a> {
    /// The message that launched the thread, for its initial title.
    Initial(&'a str),
    /// Every user and assistant message.
    Conversation,
}

/// A run of a fork's source, with what tells whether the fork inherited it.
#[derive(Debug, Clone, PartialEq)]
pub struct Run {
    pub id: String,
    pub ordinal: i64,
    pub status: String,
    pub completed_at: Option<String>,
}

/// What a generation reads of the store, asked only when the decision reaches it.
pub trait Reads {
    type Error;
    /// The thread, `None` when it is missing or unreadable.
    fn thread(&mut self, thread_id: &str) -> Result<Option<Thread>, Self::Error>;
    /// The project, `None` when it is missing or deleted.
    fn project(&mut self, project_id: &str) -> Result<Option<Project>, Self::Error>;
    /// The thread's messages, oldest first, those that decode.
    fn messages(&mut self, thread_id: &str, which: Messages<'_>)
    -> Result<Vec<Value>, Self::Error>;
    /// Every run of the thread.
    fn runs(&mut self, thread_id: &str) -> Result<Vec<Run>, Self::Error>;
}

/// Whether `request_id` is still the request of a thread that was not deleted.
pub fn is_current(thread: &Thread, request_id: &str) -> bool {
    let requested = thread
        .get("titleRegeneration")
        .and_then(|regeneration| regeneration.get("requestId"))
        .and_then(Value::as_str);
    !thread.deleted() && requested == Some(request_id)
}

/// The messages `kind` generates from: the launch's message for an initial title that names it,
/// the conversation otherwise.
pub fn messages_for(kind: &Value) -> Messages<'_> {
    match kind["messageId"].as_str() {
        Some(message_id) if kind["type"] == "initial" => Messages::Initial(message_id),
        _ => Messages::Conversation,
    }
}

/// What the request generates from, read in order: the thread, its project, its messages and
/// the history a fork inherited.
pub fn prepare<R: Reads>(
    reads: &mut R,
    thread_id: &str,
    request_id: &str,
    kind: &Value,
) -> Result<Prepared, R::Error> {
    let Some(thread) = reads
        .thread(thread_id)?
        .filter(|thread| is_current(thread, request_id))
    else {
        return Ok(Prepared::Stale);
    };
    let project_id = thread.text("projectId").unwrap_or_default().to_owned();
    let Some(project) = reads.project(&project_id)? else {
        return Ok(Prepared::Done(Outcome::Failed(
            "This thread's project no longer exists.".to_owned(),
        )));
    };
    let messages = reads.messages(thread_id, messages_for(kind))?;
    let mut input = json!({
        "kind": kind,
        "projectId": project_id,
        "projectTitle": project.title,
        "workspaceRoot": project.workspace_root,
        "worktreePath": thread.get("worktreePath").cloned().unwrap_or(Value::Null),
        "threadTitle": thread.text("title").unwrap_or_default(),
        "messages": messages,
    });
    if let Some(source) = fork_source(reads, &thread)? {
        input["forkSource"] = source;
    }
    Ok(Prepared::Generate(input))
}

/// `forkInheritedRunOrdinals`: the ordinals of the runs a fork made at `forked_at` inherited; a
/// run rewound before the fork was never the fork's.
pub fn inherited_ordinals(runs: Vec<Run>, forked_at: i64) -> HashMap<String, i64> {
    runs.into_iter()
        .filter(|run| {
            !(run.status == "rolled_back"
                && run
                    .completed_at
                    .as_deref()
                    .and_then(parse_millis)
                    .is_some_and(|at| at < forked_at))
        })
        .map(|run| (run.id, run.ordinal))
        .collect()
}

/// Whether a source's message is part of what a fork through `fork_ordinal` inherited: a
/// finished message of an inherited run through the fork point, or of no run in an imported
/// transcript.
pub fn inherited_message(
    message: &Value,
    ordinals: &HashMap<String, i64>,
    fork_ordinal: i64,
    imported: bool,
) -> bool {
    message["streaming"] != true
        && match message["runId"].as_str() {
            None => imported,
            Some(run) => ordinals.get(run).is_some_and(|at| *at <= fork_ordinal),
        }
}

/// `forkSource`: the messages a fork inherited from its ancestors, oldest first, and the title
/// of the thread it was forked from; `None` for a thread that is no fork, or one whose source is
/// gone. Each ancestor is read in turn (the thread, its runs, then its messages), until one is
/// not a fork, repeats, or no longer has the run it was forked at.
fn fork_source<R: Reads>(reads: &mut R, thread: &Thread) -> Result<Option<Value>, R::Error> {
    let mut title: Option<Value> = None;
    let mut history: Vec<Vec<Value>> = Vec::new();
    let mut seen = HashSet::from([thread.id().to_owned()]);
    let mut current = thread.clone();
    while let Some((parent, run_id)) =
        fork_parent(&current).map(|(parent, run_id)| (parent.to_owned(), run_id.to_owned()))
    {
        if !seen.insert(parent.clone()) {
            break;
        }
        // A deleted source should not cost the fork its title.
        let Some(source) = reads.thread(&parent)? else {
            return Ok(None);
        };
        let forked_at = current
            .text("createdAt")
            .and_then(parse_millis)
            .unwrap_or(i64::MAX);
        let ordinals = inherited_ordinals(reads.runs(&parent)?, forked_at);
        let Some(&fork_ordinal) = ordinals.get(&run_id) else {
            break;
        };
        let imported = source.text("historyOrigin") == Some("v1_import");
        let messages = reads
            .messages(&parent, Messages::Conversation)?
            .into_iter()
            .filter(|message| inherited_message(message, &ordinals, fork_ordinal, imported))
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

/// `thread.title.regeneration.complete` as upstream's decider applies it to `thread_id`, read
/// while the request is still its own, at `now`: the new title, the outcome of a regeneration,
/// and the end of `titleRegeneration`, with the effect that applies a changed title to the
/// provider session.
pub fn complete(
    thread_id: &str,
    mut thread: Thread,
    request_id: &str,
    regenerate: bool,
    outcome: &Outcome,
    now: &str,
) -> Result<Plan, Refusal> {
    let previous = thread.text("title").map(str::to_owned);
    if let Outcome::Renamed(title) = outcome {
        // The command's title is a `TrimmedNonEmptyString`.
        let title = js_trim(title);
        if title.is_empty() {
            return Err(Refusal::Dispatch(
                "The generated title is empty.".to_owned(),
            ));
        }
        thread.set("title", json!(title));
        thread.set("titleRenamed", json!(false));
    }
    if regenerate {
        let mut last = Map::new();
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
        return Err(Refusal::NotApplied(
            "a thread Rust cannot write exactly".to_owned(),
        ));
    };
    let mut plan = Plan {
        events: vec![Event {
            kind: "thread.metadata-updated",
            thread_id: thread_id.to_owned(),
            provider_instance_id: thread.provider_instance_id().map(str::to_owned),
            occurred_at: now.to_owned(),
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
    Ok(plan)
}
