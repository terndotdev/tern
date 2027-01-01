//! Workflow runs, as the app keeps them for each server it follows.
//!
//! - [`state::Workflows`] is what one server said of its runs, the run that
//!   is open and what the user asked of them. The app keeps one beside each
//!   server's backend and tells it how the connection stands
//!   ([`state::Workflows::status`]), what the server can do
//!   ([`state::Workflows::config`]) and what it sent
//!   ([`state::Workflows::receive`]).
//! - [`launch`] is what a user fills in to have a workflow run, now or on a
//!   schedule. [`names`] has the words for tern's own workflows.
//! - [`older`] holds the runs that ended before those the server sends by
//!   itself.
//! - [`steps`] says how far the steps of the open run are, [`layout`] where
//!   each sits when they are drawn as a flow, [`viewport`] how much of the flow
//!   shows at once, and [`activity`] what has happened in the run.
//! - [`state::library`] is the workflows there are to start runs from, and
//!   what the user reads of one before they approve it. [`state::schedules`]
//!   is what starts them by itself.
//! - [`sidebar`] is what the app's sidebar lists of the runs, with the threads
//!   their steps work in.
//! - [`doing`] is what the user does on the page, and [`shown`] what that is given.
//! - [`server`] asks the server: for the run that is open, for the runs again
//!   or for older ones, for a workflow, for a plan, and to carry out a
//!   [`Command`].

use std::cmp::Ordering;

use tern_core::RpcError;
pub use tern_core::server_events::{ConnectionStatus, WorkflowEvent};
use tern_protocol::ids::{WorkflowQuestionId, WorkflowRunId, WorkflowTriggerId};
use tern_protocol::shell::{ThreadShell, WorkflowOrigin};
use tern_protocol::workflow::{
    WorkflowAnswerInput, WorkflowApproveInput, WorkflowCancelInput, WorkflowDecision,
    WorkflowDefinitionDetail, WorkflowDefinitionRef, WorkflowErrorReason, WorkflowPinInput,
    WorkflowQuestion, WorkflowRenameInput, WorkflowRequestError, WorkflowRun, WorkflowRunRef,
    WorkflowRunStatus, WorkflowStartInput, WorkflowStartResult, WorkflowStepAgentsInput,
    WorkflowTrigger, WorkflowTriggerRef, WorkflowTriggerSaveInput, WorkflowTriggerSwitchInput,
    WorkflowWait, WorkflowWithdrawInput,
};

pub mod activity;
pub mod doing;
pub mod launch;
pub mod layout;
pub mod names;
pub mod older;
pub mod server;
pub mod shown;
pub mod sidebar;
pub mod state;
pub mod steps;
pub mod viewport;

/// The step that `thread` is the thread of, or `None` for any other thread. A
/// subagent of a step's agent is none, though its thread names the run and the
/// step as well: the server makes it as a copy of the step's.
pub fn step_of(thread: &ThreadShell) -> Option<&WorkflowOrigin> {
    let is_step = thread.lineage.workflow_step == Some(true);
    thread.workflow_run.as_ref().filter(|_| is_step)
}

/// Which runs a list shows, as upstream's tabs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Filter {
    NeedsYou,
    Running,
    All,
}

impl Filter {
    pub(crate) fn shows(self, group: Group) -> bool {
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
                Some(WorkflowWait::Signal | WorkflowWait::Unknown) | None => State::Waiting,
            },
            WorkflowRunStatus::Unknown => State::Unknown,
        }
    }
}

/// Whether `run` has ended, also in a way a newer server added.
fn has_ended(run: &WorkflowRun) -> bool {
    run.status.has_ended() || run.ended_at.is_some()
}

/// Where `one` goes beside `other` of the same group: the pinned runs are over
/// the others, the last to be pinned at the top as with threads, and the last to
/// change is over the rest.
fn in_group(one: &WorkflowRun, other: &WorkflowRun) -> Ordering {
    // The server writes every time the same way, so they sort as text.
    let pinned = other.pinned_at.cmp(&one.pinned_at);
    pinned.then_with(|| other.updated_at.cmp(&one.updated_at))
}

/// What a user asks of a server's workflows.
#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    /// Sent again after it failed, it keeps its key, so a start the server
    /// took after all makes no second run.
    Start(WorkflowStartInput),
    Resume(WorkflowRunRef),
    /// Lets the steps under way finish and starts no other until the run is
    /// resumed.
    Pause(WorkflowRunRef),
    /// Gives steps that have not started other agents.
    SetAgents(WorkflowStepAgentsInput),
    /// Has a paused run go on, with steps that failed tried again by other
    /// agents.
    RetryWithAgents(WorkflowStepAgentsInput),
    Cancel(WorkflowCancelInput),
    /// Pins a run or unpins it.
    Pin(WorkflowPinInput),
    Rename(WorkflowRenameInput),
    /// Deletes a run that has ended, with what is kept of its steps.
    Delete(WorkflowRunRef),
    Answer(WorkflowAnswerInput),
    Withdraw(WorkflowWithdrawInput),
    /// Lets runs start from a definition as the user read it.
    Approve(WorkflowApproveInput),
    /// Deletes a definition's file and every approval of it.
    RemoveDefinition(WorkflowDefinitionRef),
    /// Makes a schedule, or changes one. Sent again after it failed, it keeps
    /// its id, so one the server saved after all is not made twice.
    SaveTrigger(WorkflowTriggerSaveInput),
    /// Turns a schedule on or off.
    SwitchTrigger(WorkflowTriggerSwitchInput),
    DeleteTrigger(WorkflowTriggerRef),
}

/// What a command acts on. Two that act on the same are not sent at once.
#[derive(Debug, PartialEq, Eq)]
enum Target<'a> {
    Start(&'a str),
    /// Whether the run goes on.
    Course(&'a WorkflowRunId),
    Agents(&'a WorkflowRunId),
    Cancel(&'a WorkflowRunId),
    Pin(&'a WorkflowRunId),
    Title(&'a WorkflowRunId),
    Delete(&'a WorkflowRunId),
    Question(&'a WorkflowQuestionId),
    /// By its name.
    Definition(&'a str),
    Trigger(&'a WorkflowTriggerId),
}

impl Command {
    /// The run it is about. `None` for a start, which makes one, and for what
    /// is about a definition or a schedule.
    pub fn run(&self) -> Option<&WorkflowRunId> {
        match self {
            Self::Start(_) | Self::Approve(_) | Self::RemoveDefinition(_) => None,
            Self::SaveTrigger(_) | Self::SwitchTrigger(_) | Self::DeleteTrigger(_) => None,
            Self::Resume(input) | Self::Pause(input) | Self::Delete(input) => Some(&input.run_id),
            Self::SetAgents(input) | Self::RetryWithAgents(input) => Some(&input.run_id),
            Self::Pin(input) => Some(&input.run_id),
            Self::Rename(input) => Some(&input.run_id),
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

    /// The name of the definition it is about, if it is about one.
    pub fn definition(&self) -> Option<&str> {
        match self.target() {
            Target::Definition(name) => Some(name),
            _ => None,
        }
    }

    /// The schedule it is about, if it is about one.
    pub fn trigger(&self) -> Option<&WorkflowTriggerId> {
        match self.target() {
            Target::Trigger(trigger) => Some(trigger),
            _ => None,
        }
    }

    /// The agents it gives steps, if it gives any.
    pub fn agents(&self) -> Option<&WorkflowStepAgentsInput> {
        match self {
            Self::SetAgents(input) | Self::RetryWithAgents(input) => Some(input),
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
            Self::Resume(input) | Self::Pause(input) => Target::Course(&input.run_id),
            Self::RetryWithAgents(input) => Target::Course(&input.run_id),
            Self::SetAgents(input) => Target::Agents(&input.run_id),
            Self::Cancel(input) => match &input.question {
                Some(question) => Target::Question(&question.question_id),
                None => Target::Cancel(&input.run_id),
            },
            Self::Pin(input) => Target::Pin(&input.run_id),
            Self::Rename(input) => Target::Title(&input.run_id),
            Self::Delete(input) => Target::Delete(&input.run_id),
            Self::Answer(input) => Target::Question(&input.question_id),
            Self::Withdraw(input) => Target::Question(&input.question_id),
            Self::Approve(input) => Target::Definition(&input.name),
            Self::RemoveDefinition(input) => Target::Definition(&input.name),
            Self::SaveTrigger(input) => Target::Trigger(&input.trigger_id),
            Self::SwitchTrigger(input) => Target::Trigger(&input.trigger_id),
            Self::DeleteTrigger(input) => Target::Trigger(&input.trigger_id),
        }
    }
}

/// What the server did for a command.
#[derive(Debug, Clone, PartialEq)]
pub enum Done {
    Started(WorkflowStartResult),
    /// `false` when the run was not paused, as after someone else resumed it.
    Resumed(bool),
    /// `false` when the run was paused already.
    Paused(bool),
    /// The steps have the agents they were given, and a run that was to try
    /// them again goes on.
    AgentsChanged,
    Cancelled,
    /// The run is pinned, unpinned or renamed.
    Edited,
    /// The run is gone.
    Deleted,
    Decided(WorkflowDecision),
    /// With what the definition says now.
    Approved(Box<WorkflowDefinitionDetail>),
    Removed,
    /// With the schedule as it was left.
    Scheduled(Box<WorkflowTrigger>),
    Unscheduled,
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
    pub(crate) fn said(error: &RpcError) -> Self {
        if let RpcError::Failed(value) = error
            && let Ok(refusal) = serde_json::from_value(value.clone())
        {
            return Self::Refused(refusal);
        }
        Self::Failed(error.to_string())
    }

    /// Why a command came back without having been done.
    pub fn undone(error: &RpcError) -> Self {
        match error {
            RpcError::Interrupted | RpcError::Closed(_) | RpcError::Decode(_) => Self::Unanswered,
            RpcError::Failed(_) | RpcError::Defect(_) | RpcError::Encode(_) => Self::said(error),
        }
    }

    /// Why the server refused, if it did.
    pub fn refusal(&self) -> Option<WorkflowErrorReason> {
        match self {
            Self::Refused(refusal) => Some(refusal.reason),
            _ => None,
        }
    }

    /// Whether what it was asked of is not on the server, or no longer.
    pub fn is_not_found(&self) -> bool {
        self.refusal() == Some(WorkflowErrorReason::NotFound)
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
            self.refusal(),
            Some(
                WorkflowErrorReason::Decided
                    | WorkflowErrorReason::Stale
                    | WorkflowErrorReason::Ended
            )
        )
    }
}
