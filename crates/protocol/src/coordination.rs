//! The threads agents work through: a thread whose agent started others, with
//! those, what each is at and what it asks of a person. A tern-only stream.
//!
//! A thread belongs to the one whose agent started it, as a task it delegated
//! or as a thread of its own. Such threads can start others in turn, so each
//! graph is a tree that starts at the thread no other started.
//!
//! - Nothing is declared up front, unlike the steps of a workflow run
//!   (`crate::workflow`): a graph is what the server's threads say at the time.
//! - Every item says up to which event of the server it was read. That only
//!   goes up, also across a restart of the server, and a graph comes whole each
//!   time it changed.
//! - A server without them leaves `EnvironmentCapabilities::coordination` out.

use serde::{Deserialize, Serialize};

use crate::ids::{ProjectId, RuntimeRequestId, ThreadId};
use crate::issue_list::IssueState;
use crate::pull_request::ThreadPullRequestLink;
use crate::shell::ModelSelection;

/// Streams [`CoordinationItem`]s: a snapshot first, then one item for each
/// graph that changed.
pub const SUBSCRIBE: &str = "tern.coordination.subscribe";

/// How many workers with nothing left to do a [`CoordinationGraph`] holds.
pub const FINISHED_WORKERS: usize = 12;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind")]
pub enum CoordinationItem {
    /// Takes the place of every graph a client holds.
    #[serde(rename = "snapshot")]
    Snapshot {
        sequence: u64,
        graphs: Vec<CoordinationGraph>,
    },
    /// A graph that is new, or takes the place of the one with its coordinator.
    #[serde(rename = "graph.updated")]
    GraphUpdated {
        sequence: u64,
        graph: Box<CoordinationGraph>,
    },
    /// Its coordinator is archived, deleted or settled, has no worker left, or
    /// turned out to be the worker of another.
    #[serde(rename = "graph.removed", rename_all = "camelCase")]
    GraphRemoved {
        sequence: u64,
        coordinator_id: ThreadId,
    },
    /// An item kind a newer server added.
    #[serde(other)]
    Unknown,
}

/// A coordinator and the workers it started, itself or through them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinationGraph {
    /// The first of `threads`, which names the graph.
    pub coordinator_id: ThreadId,
    /// The coordinator, then its workers in the order they were started, so
    /// each comes after the thread that started it.
    pub threads: Vec<CoordinationThread>,
    /// How many more workers there are with nothing left to do, which started
    /// before the [`FINISHED_WORKERS`] that are here.
    #[serde(default)]
    pub older: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinationThread {
    pub thread_id: ThreadId,
    pub project_id: ProjectId,
    pub title: String,
    /// The thread of the graph that started it. `None` for the coordinator.
    #[serde(default)]
    pub started_by: Option<ThreadId>,
    /// How it was started. `None` for the coordinator.
    #[serde(default)]
    pub origin: Option<CoordinationOrigin>,
    pub status: CoordinationStatus,
    /// What it waits on while it is [`CoordinationStatus::Waiting`].
    #[serde(default)]
    pub waits_on: Option<CoordinationWait>,
    /// What it asks of a person, the first asked first. It is
    /// [`CoordinationStatus::Blocked`] while there is any.
    #[serde(default)]
    pub asks: Vec<CoordinationAsk>,
    pub model_selection: ModelSelection,
    /// The branch it works on, when the server knows it.
    #[serde(default)]
    pub branch: Option<String>,
    /// Its own worktree. `None` when it works in its project's folder.
    #[serde(default)]
    pub worktree_path: Option<String>,
    #[serde(default)]
    pub pull_requests: Vec<ThreadPullRequestLink>,
    #[serde(default)]
    pub issues: Vec<CoordinationIssue>,
    /// Why it failed, while it is [`CoordinationStatus::Failed`].
    #[serde(default)]
    pub error: Option<String>,
    /// ISO 8601, like every timestamp in this module.
    pub created_at: String,
    /// When its latest work began.
    #[serde(default)]
    pub started_at: Option<String>,
    /// When its latest work ended. `None` while it goes on.
    #[serde(default)]
    pub ended_at: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CoordinationOrigin {
    /// A task given to an agent, which reports to the thread that gave it.
    /// Thread lists leave it out.
    Delegated,
    /// A thread of its own.
    Launched,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CoordinationStatus {
    /// It has not been asked for anything yet.
    Idle,
    Running,
    /// It goes on by itself, once what it waits on is there
    /// ([`CoordinationThread::waits_on`]).
    Waiting,
    /// On a person, for one of its [`asks`](CoordinationThread::asks).
    Blocked,
    Completed,
    Failed,
    /// A person or another agent stopped it.
    Stopped,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CoordinationWait {
    /// Its turn to start.
    Queue,
    /// Other threads or agents.
    Threads,
    /// What happens to a pull request it watches, such as its checks.
    PullRequest,
    /// Something it left at work, such as a command.
    Background,
    /// The reset of a usage limit, after which the server goes on with it.
    UsageLimit,
    #[serde(other)]
    Unknown,
}

/// What a thread asks of a person, who answers it in the thread.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinationAsk {
    pub id: RuntimeRequestId,
    pub kind: CoordinationAskKind,
    /// The question, or what it asks to do, in the agent's words. `None` when
    /// it gave none.
    #[serde(default)]
    pub text: Option<String>,
    /// The answers it offers, as a person reads them.
    #[serde(default)]
    pub choices: Vec<String>,
    pub asked_at: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CoordinationAskKind {
    /// Whether it may do something.
    Approval,
    Question,
    /// A secret, such as a password.
    Secret,
    #[serde(other)]
    Unknown,
}

/// An issue linked to a thread.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinationIssue {
    /// The project whose tracker has it.
    pub project_id: ProjectId,
    /// Such as `#123`.
    pub display_key: String,
    pub title: String,
    pub url: String,
    /// Where it stands at its tracker. `None` until the server has read it.
    #[serde(default)]
    pub state: Option<IssueState>,
}
