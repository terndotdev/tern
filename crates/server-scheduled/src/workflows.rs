//! Workflows: runs of several steps built from tern's own templates (#1174), kept in upstream's
//! workflow tables so a run's progress survives a restart of the server.
//!
//! - A run is one template's name and version, started once per idempotency key, with the
//!   inputs it keeps for its whole life and the title and subject it was started with.
//! - A step records each attempt, its outcome and the thread an agent step works in. A
//!   completed step keeps a [`Checkpoint`]: the whole output the steps after it read, which a
//!   run resumed after a restart reads back instead of doing the step again.
//! - A run that has ended, whether completed, stopped, skipped or cancelled, never changes again.
//! - A run follows a [`plan::Plan`] that one of tern's templates builds from the run's inputs,
//!   and [`engine::Engine`] carries it out: it starts, pauses, resumes and cancels runs, and picks
//!   up the runs a restart left unfinished from their checkpoints.
//! - An ask step puts a question to a person, and the run waits for the answer, which a restart
//!   keeps; [`questions`] lists, answers and withdraws them.
//!
//! Which record owns what, and how a run's records change over its life, follow upstream's
//! `workflows/WorkflowStore.ts`. The operations are in [`store`].

pub mod engine;
pub mod plan;
pub mod questions;
pub mod store;

use jiff::Timestamp;
use serde_json::Value;

/// Where the workflows read the time, so tests can move it.
pub trait Clock: Send + Sync + 'static {
    fn now(&self) -> Timestamp;
}

/// The system's clock.
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Timestamp {
        Timestamp::now()
    }
}

/// A closed set of names as the tables spell them, with the conversions both ways.
macro_rules! names {
    ($(#[$meta:meta])* $name:ident { $($(#[$doc:meta])* $variant:ident => $text:literal,)+ }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum $name {
            $($(#[$doc])* $variant,)+
        }

        impl $name {
            pub fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $text,)+
                }
            }

            pub fn parse(text: &str) -> Option<Self> {
                match text {
                    $($text => Some(Self::$variant),)+
                    _ => None,
                }
            }
        }
    };
}

names! {
    /// Where a run is in its life (`WorkflowRunStatus`).
    RunStatus {
        Running => "running",
        /// Waiting on something outside the run: an agent, a person or a timer.
        Waiting => "waiting",
        /// Stopped by a failure until it is resumed.
        Paused => "paused",
        Completed => "completed",
        /// Ended by the workflow before its last step.
        Stopped => "stopped",
        /// Ended by the workflow as not its to do.
        Skipped => "skipped",
        Cancelled => "cancelled",
    }
}

impl RunStatus {
    /// Whether the run has ended, after which nothing of it changes.
    pub fn has_ended(self) -> bool {
        matches!(
            self,
            Self::Completed | Self::Stopped | Self::Skipped | Self::Cancelled
        )
    }
}

names! {
    /// What a run that has not ended is doing, when it is not paused.
    Activity {
        Running => "running",
        Waiting => "waiting",
    }
}

names! {
    /// How a run ended (`runEnded`'s statuses).
    Outcome {
        Completed => "completed",
        Stopped => "stopped",
        Skipped => "skipped",
        Cancelled => "cancelled",
    }
}

names! {
    /// What a step does (`WorkflowStep.kind`).
    StepKind {
        /// Work the server does itself.
        Step => "step",
        /// Waiting for a signal.
        Wait => "wait",
        /// An agent's turn in a thread.
        Agent => "agent",
        /// A question to a person.
        Ask => "ask",
        Sleep => "sleep",
        /// Waiting for a place in a pool.
        Queue => "queue",
    }
}

names! {
    /// Where a step is (`WorkflowStep.status`).
    StepStatus {
        Running => "running",
        Completed => "completed",
        Failed => "failed",
        /// It acted outside the server, which lost sight of it before learning how it ended, so
        /// a person checks what it did before it is run again.
        Interrupted => "interrupted",
    }
}

/// The one thing a run is about (`WorkflowRunSubject`), such as an issue or a thread.
#[derive(Debug, Clone, PartialEq)]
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
    pub title: String,
    pub subject: Option<Subject>,
    pub status: RunStatus,
    /// Why it is paused, what it waits on, or how it ended.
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
}

/// A run with what it was started with.
#[derive(Debug, Clone, PartialEq)]
pub struct Run {
    pub summary: RunSummary,
    pub input: Value,
}

/// The thread an agent step works in.
#[derive(Debug, Clone, PartialEq)]
pub struct StepThread {
    pub thread_id: String,
    /// The linked environment the thread is in; `None` for this server.
    pub environment_id: Option<String>,
    /// The step's own turn, so cancelling the run stops that turn and not the whole thread.
    pub turn_id: Option<String>,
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
