//! Workflow runs, as the app keeps them for each server it follows.
//!
//! - [`state::Workflows`] is what one server said of its runs, the run that
//!   is open and what the user asked of them. The app keeps one beside each
//!   server's backend and tells it how the connection stands
//!   ([`state::Workflows::status`]), what the server can do
//!   ([`state::Workflows::config`]) and what it sent
//!   ([`state::Workflows::receive`]).
//! - [`launch`] is what a user fills in to start a run, and the plan of one
//!   before it starts. [`names`] has the words for tern's own workflows.
//! - [`older`] holds the runs that ended before those the server sends by
//!   itself.
//! - [`steps`] says how far the steps of the open run are, [`layout`] where
//!   each sits when they are drawn as a flow, and [`activity`] what has
//!   happened in the run.
//! - [`server`] asks the server: for the run that is open, for the runs again
//!   or for older ones, for a plan, and to carry out a [`Command`].

use tern_core::RpcError;
use tern_protocol::ids::{WorkflowQuestionId, WorkflowRunId};
use tern_protocol::workflow::{
    WorkflowAnswerInput, WorkflowCancelInput, WorkflowDecision, WorkflowErrorReason,
    WorkflowQuestion, WorkflowRequestError, WorkflowRun, WorkflowRunRef, WorkflowRunStatus,
    WorkflowStartInput, WorkflowStartResult, WorkflowWait, WorkflowWithdrawInput,
};

pub mod activity;
pub mod launch;
pub mod layout;
pub mod names;
pub mod older;
pub mod server;
pub mod state;
pub mod steps;

/// Which runs a list shows, as upstream's tabs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Filter {
    NeedsYou,
    Running,
    All,
}

impl Filter {
    fn shows(self, group: Group) -> bool {
        match self {
            Self::NeedsYou => group == Group::NeedsYou,
            Self::Running => group == Group::Running,
            Self::All => true,
        }
    }
}

/// Where a run belongs, in the order the whole list shows them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Group {
    /// A question is open on it, or it is paused. One that is to resume by
    /// itself counts too, as upstream's: a person can look at what failed and
    /// need not wait for it.
    NeedsYou,
    Running,
    Ended,
}

/// What a run is at, as one word says it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum State {
    /// A question is open on it.
    NeedsYou,
    Working,
    /// Its steps wait for a place among those the server lets work at once.
    Queued,
    /// On something a newer server added.
    Waiting,
    Paused,
    Completed,
    /// The workflow ended it before its last step.
    Stopped,
    /// The workflow ended it as not its to do.
    Skipped,
    Cancelled,
    /// A status a newer server added.
    Unknown,
}

/// A run in a list, with the questions open on it, the first asked first.
#[derive(Debug, Clone, PartialEq)]
pub struct Listed<'a> {
    pub run: &'a WorkflowRun,
    pub questions: Vec<&'a WorkflowQuestion>,
}

impl Listed<'_> {
    pub fn group(&self) -> Group {
        if has_ended(self.run) {
            Group::Ended
        } else if !self.questions.is_empty() || self.run.status == WorkflowRunStatus::Paused {
            Group::NeedsYou
        } else {
            Group::Running
        }
    }

    pub fn state(&self) -> State {
        match self.run.status {
            WorkflowRunStatus::Completed => State::Completed,
            WorkflowRunStatus::Stopped => State::Stopped,
            WorkflowRunStatus::Skipped => State::Skipped,
            WorkflowRunStatus::Cancelled => State::Cancelled,
            // It holds the run back, whatever else the run asks.
            WorkflowRunStatus::Paused => State::Paused,
            _ if self.group() == Group::NeedsYou => State::NeedsYou,
            WorkflowRunStatus::Running => State::Working,
            WorkflowRunStatus::Waiting => match self.run.waits_on {
                // Its answer was just taken, and the run goes on with it.
                Some(WorkflowWait::Question | WorkflowWait::Agent) => State::Working,
                Some(WorkflowWait::Queue) => State::Queued,
                Some(WorkflowWait::Unknown) | None => State::Waiting,
            },
            WorkflowRunStatus::Unknown => State::Unknown,
        }
    }
}

/// Whether `run` has ended, also in a way a newer server added.
fn has_ended(run: &WorkflowRun) -> bool {
    run.status.has_ended() || run.ended_at.is_some()
}

/// What a user asks of a server's workflows.
#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    /// Sent again after it failed, it keeps its key, so a start the server
    /// took after all makes no second run.
    Start(WorkflowStartInput),
    Resume(WorkflowRunRef),
    Cancel(WorkflowCancelInput),
    Answer(WorkflowAnswerInput),
    Withdraw(WorkflowWithdrawInput),
}

/// What a command acts on. Two that act on the same are not sent at once.
#[derive(Debug, PartialEq, Eq)]
enum Target<'a> {
    Start(&'a str),
    Resume(&'a WorkflowRunId),
    Cancel(&'a WorkflowRunId),
    Question(&'a WorkflowQuestionId),
}

impl Command {
    /// The run it is about. `None` for a start, which makes one.
    pub fn run(&self) -> Option<&WorkflowRunId> {
        match self {
            Self::Start(_) => None,
            Self::Resume(input) => Some(&input.run_id),
            Self::Cancel(input) => Some(&input.run_id),
            Self::Answer(input) => Some(&input.run_id),
            Self::Withdraw(input) => Some(&input.run_id),
        }
    }

    /// The question it decides, if it decides one.
    pub fn question(&self) -> Option<&WorkflowQuestionId> {
        match self.target() {
            Target::Question(question) => Some(question),
            _ => None,
        }
    }

    /// Whether it says how a question ends, rather than what becomes of the
    /// run.
    fn is_answer(&self) -> bool {
        matches!(self, Self::Answer(_) | Self::Withdraw(_))
    }

    fn target(&self) -> Target<'_> {
        match self {
            Self::Start(input) => Target::Start(&input.idempotency_key),
            Self::Resume(input) => Target::Resume(&input.run_id),
            Self::Cancel(input) => match &input.question {
                Some(question) => Target::Question(&question.question_id),
                None => Target::Cancel(&input.run_id),
            },
            Self::Answer(input) => Target::Question(&input.question_id),
            Self::Withdraw(input) => Target::Question(&input.question_id),
        }
    }
}

/// What the server did for a command.
#[derive(Debug, Clone, PartialEq)]
pub enum Done {
    Started(WorkflowStartResult),
    /// `false` when the run was not paused, as after someone else resumed it.
    Resumed(bool),
    Cancelled,
    Decided(WorkflowDecision),
}

/// Why something asked of the server was not done, or may not have been.
#[derive(Debug, Clone, PartialEq)]
pub enum Failure {
    /// The server was not connected, so it was not sent, and is not later.
    Offline,
    /// The connection closed or no answer came that tern can read, so the
    /// server may have done it. What the run shows once the server is back
    /// says whether it did.
    Unanswered,
    /// The server refused it and says why. A question someone else decided
    /// first comes with the decision.
    Refused(WorkflowRequestError),
    /// Something else went wrong, in words.
    Failed(String),
}

impl Failure {
    /// What `error` says: the server's own refusal, or what went wrong.
    fn said(error: &RpcError) -> Self {
        if let RpcError::Failed(value) = error
            && let Ok(refusal) = serde_json::from_value(value.clone())
        {
            return Self::Refused(refusal);
        }
        Self::Failed(error.to_string())
    }

    /// Why a command came back without having been done.
    fn undone(error: &RpcError) -> Self {
        match error {
            RpcError::Interrupted | RpcError::Closed(_) | RpcError::Decode(_) => Self::Unanswered,
            RpcError::Failed(_) | RpcError::Defect(_) | RpcError::Encode(_) => Self::said(error),
        }
    }

    /// How the question was decided, when that is why the server refused.
    fn decision(&self) -> Option<&WorkflowDecision> {
        match self {
            Self::Refused(refusal) => refusal.decision.as_deref(),
            _ => None,
        }
    }

    /// Whether it says that the question the command was to decide is no
    /// longer open.
    fn settles(&self) -> bool {
        matches!(
            self,
            Self::Refused(WorkflowRequestError {
                reason: WorkflowErrorReason::Decided
                    | WorkflowErrorReason::Stale
                    | WorkflowErrorReason::Ended,
                ..
            })
        )
    }
}
