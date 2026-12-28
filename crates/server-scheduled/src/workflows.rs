//! Workflows: runs of several steps built from tern's own templates (#1174), kept in upstream's
//! workflow tables so a run's progress survives a restart of the server.
//!
//! - A run is one template's name and version, started once per idempotency key, with the
//!   inputs it keeps for its whole life and the title and subject it was started with.
//! - Beside tern's own templates are the ones people and agents write as JSON definitions
//!   ([`definitions`]). A person approves each version, and a run keeps the one it started with.
//! - A step records each attempt, its outcome and the thread an agent step works in. A
//!   completed step keeps a [`Checkpoint`]: the whole output the steps after it read, which a
//!   run resumed after a restart reads back instead of doing the step again.
//! - A run that has ended, whether completed, stopped, skipped or cancelled, never changes again.
//! - A run follows a [`plan::Plan`] that one of tern's [`templates`] builds from the run's inputs,
//!   and [`engine::Engine`] carries it out: it starts, pauses, resumes and cancels runs, and picks
//!   up the runs a restart left unfinished from their checkpoints.
//! - Branches run side by side, and [`pools`] limit how many steps work at once across every run:
//!   a step without a place waits in line for one, which a restart keeps.
//! - An agent step works in a regular thread of its own, which it links to ([`agent`]), in the
//!   project's folder or in a worktree the run owns ([`workspace`]).
//! - An agent step can say what its agent [`returns`] as data, and a step can work through a list in
//!   that with one agent for each item, which the run's plan names once the list is there
//!   ([`plan::Each`]).
//! - A person can give a step another agent until it starts, or as it is tried again after a failure
//!   ([`agents`]).
//! - An ask step puts a question to a person, and the run waits for the answer, which a restart
//!   keeps; [`questions`] lists, answers and withdraws them.
//! - What else a step needs done, such as reading what a run changed or publishing it as a pull
//!   request that was confirmed, is one of tern's own operations ([`builtin`]).
//! - A step can wait for something outside the server, such as that pull request's checks, for as
//!   long as it takes ([`waits`]).
//! - A template's saved inputs can start a run by themselves, every so often or at a time of day
//!   ([`triggers`]).
//! - The agent of a thread can start a run too, within what its thread may do. It is told when the
//!   run ends or needs a person, and may pause, resume and cancel it ([`coordinators`]).
//! - A person starts and confirms what publishes something, unless the user's settings let agents,
//!   schedules or the run itself go on without one ([`autonomy`]).
//! - Clients follow and act on runs over their connection: [`requests`] checks and carries out what
//!   they ask, and the engine reads the records as they see them ([`engine::Engine::overview`],
//!   [`detail`](engine::Engine::detail) and [`history`](engine::Engine::history)).
//!
//! Which record owns what, and how a run's records change over its life, follow upstream's
//! `workflows/WorkflowStore.ts`. The operations are in [`store`].

pub mod agent;
pub mod agents;
pub mod autonomy;
pub mod builtin;
pub mod coordinators;
pub mod definitions;
pub mod engine;
pub mod pools;
pub mod questions;
pub mod requests;
pub mod store;
pub mod templates;
pub mod triggers;
mod views;
mod waits;
pub mod workspace;

use jiff::Timestamp;
use jiff::tz::TimeZone;
use serde::{Deserialize, Serialize};
use serde_json::Value;
pub use tern_server_workflow_model::{
    Outcome, RunStatus, StepKind, StepStatus, WorktreeState, plan, returns,
};

/// Where the workflows read the time, so tests can move it.
pub trait Clock: Send + Sync + 'static {
    fn now(&self) -> Timestamp;

    /// The zone the server is in now, whose wall clock a time of day is read on.
    fn time_zone(&self) -> TimeZone {
        TimeZone::system()
    }
}

/// The system's clock.
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Timestamp {
        Timestamp::now()
    }
}

/// The one thing a run is about (`WorkflowRunSubject`), such as an issue or a thread.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Subject {
    pub kind: String,
    pub key: String,
    pub address: Value,
    /// Empty when whoever started the run did not know it.
    pub title: String,
    pub url: Option<String>,
}

/// What starts a run.
#[derive(Debug, Clone, PartialEq)]
pub struct NewRun {
    /// The template's name.
    pub workflow: String,
    /// The template's version, which the run keeps for its whole life.
    pub version: u32,
    /// A second start under the same key returns the first run.
    pub idempotency_key: String,
    /// Empty for the workflow's name and the key, as upstream titles a run.
    pub title: String,
    /// The template's parameters, which the run is recovered from.
    pub input: Value,
    pub subject: Option<Subject>,
}

/// A run as lists show it: everything but what it was started with.
#[derive(Debug, Clone, PartialEq)]
pub struct RunSummary {
    pub id: String,
    pub workflow: String,
    pub version: u32,
    /// What runs it: [`store::ENGINE`] for tern's executor.
    pub engine: String,
    pub idempotency_key: String,
    /// What it was started with, which its steps' threads and its agents go by.
    pub title: String,
    /// What a person renamed it to, for people to see.
    pub renamed: Option<String>,
    /// When a person pinned it, if it is pinned.
    pub pinned_at: Option<String>,
    pub subject: Option<Subject>,
    pub status: RunStatus,
    /// Why it is paused or how it ended, or what it waits on: `question` or `agent` and the step,
    /// or `queue` and the pool.
    pub detail: Option<String>,
    /// What an ended run produced.
    pub result: Option<Value>,
    /// How many times in a row a failing step has paused it.
    pub pauses: u32,
    /// Paused until a person resumes it, rather than resumed by itself after a rest.
    pub held: bool,
    pub started_at: String,
    pub updated_at: String,
    pub ended_at: Option<String>,
    /// Names the content of the definition it follows; `None` for one of tern's own templates.
    pub definition_hash: Option<String>,
    /// The thread whose agent started it ([`coordinators`]); `None` when no agent did.
    pub coordinator: Option<String>,
}

/// A run with what it was started with.
#[derive(Debug, Clone, PartialEq)]
pub struct Run {
    pub summary: RunSummary,
    pub input: Value,
    /// The definition it follows; `None` for one of tern's own templates.
    pub definition: Option<definitions::Kept>,
}

/// The thread an agent step works in.
#[derive(Debug, Clone, PartialEq)]
pub struct StepThread {
    pub thread_id: String,
    /// The linked environment the thread is in; `None` for this server.
    pub environment_id: Option<String>,
    /// The step's own turn, so cancelling the run stops that turn and not the whole thread: the id
    /// of the message that asks for it, which is known before the turn starts and stays the same
    /// when a restart cuts the turn and another continues it.
    pub turn_id: Option<String>,
}

/// Where a step stands in line for a place in a pool ([`pools`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueuePosition {
    pub pool: String,
    /// How many asked for a place before it and still wait.
    pub ahead: u32,
}

/// A step as a person reads it.
#[derive(Debug, Clone, PartialEq)]
pub struct Step {
    pub name: String,
    pub kind: StepKind,
    pub status: StepStatus,
    /// How many times it has been started; the latest is the one that counts.
    pub attempts: u32,
    pub detail: Option<String>,
    /// Set while it waits for a place in a pool: before it starts, or before it goes on once the
    /// run it was running in is resumed after a restart.
    pub queue: Option<QueuePosition>,
    pub thread: Option<StepThread>,
    /// What it produced, cut to a length a page can show. [`Checkpoint`] holds all of it.
    pub result: Option<Value>,
    /// What an agent said in closing, when its result is data and not that reply.
    pub said: Option<String>,
    pub started_at: String,
    pub ended_at: Option<String>,
}

/// What a completed step leaves for the steps after it: its whole output, which upstream's copy
/// for display (`result_json`, cut at 8,000 characters) may not hold. A run resumed after a
/// restart reads its completed steps' checkpoints and does not run those steps again.
#[derive(Debug, Clone, PartialEq)]
pub struct Checkpoint {
    pub output: Value,
}

/// `text` ending as a sentence, so another can follow it.
fn sentence(text: &str) -> String {
    let text = text.trim();
    if text.ends_with(['.', '!', '?', ')', ':']) {
        text.to_owned()
    } else {
        format!("{text}.")
    }
}
