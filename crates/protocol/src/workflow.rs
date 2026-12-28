//! Workflows: runs of several steps built from the server's own templates and
//! from the definitions people approved, the questions they put to a person,
//! what starts them on a schedule, and what a client may do with them.
//!
//! Methods and fields named as in `upstream/packages/contracts/src/workflow.ts`
//! mean the same there. tern adds the methods that start and plan a run,
//! withdraw a question, page through the runs that have ended, follow one run,
//! pause it, pin, rename and delete it, give its steps other agents, remove a
//! worktree it made, save what starts runs on a schedule, and write and
//! approve definitions.
//!
//! - A client names a template and its inputs, and never sends a plan, a path
//!   or a command: the server builds every plan from its own templates or from
//!   a definition a person approved ([`READ_WORKFLOW_DEFINITION`]), whose
//!   steps have no commands either.
//! - Everything read says at which `revision` of the server's workflow records
//!   it was read. A revision only goes up, also across a restart of the
//!   server, and each item holds all of what it is about, so a client keeps
//!   the item with the higher revision, whichever connection or order they
//!   come in ([`supersedes`]).
//! - A server without workflows says so by leaving
//!   `EnvironmentCapabilities::workflows` out, and answers these methods as
//!   ones it does not know.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::ids::{ProjectId, ThreadId, WorkflowQuestionId, WorkflowRunId};
use crate::scheduled_task::Schedule;
use crate::shell::ModelSelection;

pub use agents::{
    RETRY_WORKFLOW_STEPS, SET_WORKFLOW_STEP_AGENTS, WorkflowAgentLock, WorkflowStepAgentChange,
    WorkflowStepAgentsInput,
};
pub use definitions::{
    APPROVE_WORKFLOW_DEFINITION, READ_WORKFLOW_DEFINITION, REMOVE_WORKFLOW_DEFINITION,
    SAVE_WORKFLOW_DRAFT, SUBSCRIBE_WORKFLOW_DEFINITIONS, WorkflowApproval, WorkflowApproveInput,
    WorkflowDefinition, WorkflowDefinitionContent, WorkflowDefinitionDetail,
    WorkflowDefinitionMark, WorkflowDefinitionRef, WorkflowDefinitionStatus,
    WorkflowDefinitionsSnapshot, WorkflowDraftInput,
};
pub use triggers::{
    DELETE_WORKFLOW_TRIGGER, MAX_WORKFLOW_INTERVAL_MS, SAVE_WORKFLOW_TRIGGER,
    SET_WORKFLOW_TRIGGER_ENABLED, SUBSCRIBE_WORKFLOW_TRIGGERS, WorkflowGithubEvent,
    WorkflowGithubFilter, WorkflowSkipReason, WorkflowSkippedOccurrence, WorkflowTrigger,
    WorkflowTriggerRef, WorkflowTriggerRun, WorkflowTriggerSaveInput, WorkflowTriggerSwitchInput,
    WorkflowTriggersSnapshot,
};

mod agents;
mod definitions;
mod triggers;

/// Streams [`WorkflowRunsSnapshot`]s, a whole one each time it changes.
pub const SUBSCRIBE_WORKFLOWS: &str = "workflows.subscribe";

/// Takes a [`WorkflowRunRef`] and streams [`WorkflowRunDetail`]s, a whole one
/// each time the run changes. The stream ends after its last detail: once the
/// run has ended and every worktree it made is removed.
pub const SUBSCRIBE_WORKFLOW_RUN: &str = "workflows.subscribeRun";

/// Takes a [`WorkflowHistoryInput`] and returns a [`WorkflowHistoryPage`].
pub const WORKFLOW_HISTORY: &str = "workflows.history";

/// Takes a [`WorkflowPlanInput`] and returns the [`WorkflowPlan`] a run
/// started with it would follow. It starts nothing.
pub const PLAN_WORKFLOW: &str = "workflows.plan";

/// Takes a [`WorkflowStartInput`] and returns a [`WorkflowStartResult`].
pub const START_WORKFLOW: &str = "workflows.start";

/// Takes a [`WorkflowRunRef`] and returns a [`WorkflowPauseResult`]: the steps
/// under way finish, and none starts until a person resumes the run.
pub const PAUSE_WORKFLOW_RUN: &str = "workflows.pause";

/// Takes a [`WorkflowRunRef`] and returns a [`WorkflowResumeResult`]: a paused
/// run goes on, running the step that failed again.
pub const RESUME_WORKFLOW_RUN: &str = "workflows.resume";

/// Takes a [`WorkflowCancelInput`]. The run ends for good, and the turns its
/// agent steps are at stop.
pub const CANCEL_WORKFLOW_RUN: &str = "workflows.cancel";

/// Takes a [`WorkflowPinInput`]. A pinned run stays in
/// [`WorkflowRunsSnapshot::runs`] once it has ended, until it is unpinned.
///
/// A server that has this, [`RENAME_WORKFLOW_RUN`] and
/// [`DELETE_WORKFLOW_RUN`] says so with
/// `EnvironmentCapabilities::workflow_run_editing`.
pub const PIN_WORKFLOW_RUN: &str = "workflows.setPinned";

/// Takes a [`WorkflowRenameInput`]. Only what people see of the run is called
/// that: its steps, their threads and what its agents are told keep the title
/// it was started with.
pub const RENAME_WORKFLOW_RUN: &str = "workflows.rename";

/// Takes a [`WorkflowRunRef`]. The run goes for good with its steps and what
/// they came to, once it has ended; the server refuses one that has not. The
/// threads and the worktrees of its steps stay.
pub const DELETE_WORKFLOW_RUN: &str = "workflows.delete";

/// Takes a [`WorkflowAnswerInput`] and returns the [`WorkflowDecision`] it
/// made.
pub const ANSWER_WORKFLOW_QUESTION: &str = "workflows.answer";

/// Takes a [`WorkflowWithdrawInput`] and returns the [`WorkflowDecision`] it
/// made: the question ends unanswered, and the run goes on its way for that.
pub const WITHDRAW_WORKFLOW_QUESTION: &str = "workflows.withdraw";

/// Takes a [`WorkflowWorktreeRef`] and returns the [`WorkflowWorktree`] as it
/// is left. The server refuses, and says why, until the run has ended, no one
/// works in the worktree, and all of it is committed and on a remote.
pub const REMOVE_WORKFLOW_WORKTREE: &str = "workflows.removeWorktree";

/// How many runs a [`WorkflowHistoryPage`] holds.
pub const WORKFLOW_HISTORY_PAGE: usize = 50;

/// Whether what was read at `revision` takes the place of what is `held`, read
/// at that revision, if anything is. Equal ones do: a server that started again
/// may have other templates with the same records.
pub fn supersedes(revision: u64, held: Option<u64>) -> bool {
    held.is_none_or(|held| revision >= held)
}

/// One version of a template a run can be started from: one of the server's
/// own, or a definition's that a person approved.
///
/// A server from before definitions sends the name and the version alone.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowTemplate {
    pub name: String,
    pub version: u32,
    /// What its definition calls it. `None` for one of the server's own, which
    /// clients name in the user's language.
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    /// Names the content of its definition. `None` for one of the server's
    /// own.
    #[serde(default)]
    pub definition_hash: Option<String>,
    /// What a start gives it, in the order to ask for it.
    #[serde(default)]
    pub inputs: Vec<WorkflowTemplateInput>,
    /// What may start it.
    #[serde(default)]
    pub starts: Vec<WorkflowStartKind>,
    /// When its definition says a schedule could start it, for the form of a
    /// new one. It starts nothing by itself.
    #[serde(default)]
    pub schedule: Option<Schedule>,
    /// The input that has the text of the issue or the pull request a run was
    /// started for. `None` when GitHub starts none.
    #[serde(default)]
    pub github_input: Option<String>,
}

/// What a template can be started by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowStartKind {
    /// [`START_WORKFLOW`].
    Manual,
    /// A [`WorkflowTrigger`]. The server refuses one all the same when a step
    /// of the plan publishes something ([`WorkflowStepAccess::publishes`]),
    /// unless the user lets schedules start such workflows
    /// ([`WorkflowAutonomy`](crate::server::WorkflowAutonomy)).
    Schedule,
    /// A [`WorkflowTrigger`] with a [`WorkflowGithubFilter`], under the same
    /// condition.
    Github,
    #[serde(other)]
    Unknown,
}

/// An input of a template. A role of the agents that do its steps is one too,
/// of a kind that names a model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowTemplateInput {
    /// Its key in [`WorkflowStartInput::input`].
    pub name: String,
    pub kind: WorkflowInputKind,
    /// A start can still leave out what has a
    /// [`default_model`](Self::default_model), and a model that is the
    /// project's then.
    pub required: bool,
    /// How long its text can be, in UTF-16 units.
    #[serde(default)]
    pub max_length: Option<u32>,
    /// The agent a role has when a start names no other.
    #[serde(default)]
    pub default_model: Option<ModelSelection>,
    /// For the person who fills it in.
    #[serde(default)]
    pub description: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowInputKind {
    /// The id of a project of the server.
    Project,
    Text,
    /// A [`ModelSelection`].
    Model,
    /// The same, and the model of the project when a start leaves it out.
    ProjectModel,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowRunStatus {
    Running,
    /// On something outside the run; [`WorkflowRun::waits_on`] says what.
    Waiting,
    /// Until it is resumed, by itself at [`WorkflowRun::resumes_at`] or by a
    /// person.
    Paused,
    Completed,
    /// Ended by the workflow before its last step.
    Stopped,
    /// Ended by the workflow as not its to do.
    Skipped,
    Cancelled,
    /// A status a newer server added.
    #[serde(other)]
    Unknown,
}

impl WorkflowRunStatus {
    /// Whether the run has ended, after which only the worktrees it made can
    /// change.
    pub fn has_ended(self) -> bool {
        matches!(
            self,
            Self::Completed | Self::Stopped | Self::Skipped | Self::Cancelled
        )
    }
}

/// What a waiting run waits on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowWait {
    /// A person's answer to one of its questions.
    Question,
    Agent,
    /// A place among the steps the server lets work at once.
    Queue,
    /// Something outside the server, such as a pull request's checks.
    Signal,
    #[serde(other)]
    Unknown,
}

/// The one thing a run is about.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowRunSubject {
    /// `project`, or for a run that GitHub started, `issue` or `pull_request`. A
    /// client shows a kind it does not know by its title.
    pub kind: String,
    /// Its id in its kind, such as the project's, or `owner/name#1` for an
    /// issue.
    pub key: String,
    /// Empty when the server did not know it.
    pub title: String,
    #[serde(default)]
    pub url: Option<String>,
}

/// A run as lists show it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowRun {
    pub run_id: WorkflowRunId,
    pub workflow: String,
    pub version: u32,
    /// What a person renamed it to, or else what it was started with.
    pub title: String,
    /// The title it was started with, on a run that a person renamed.
    #[serde(default)]
    pub started_title: Option<String>,
    /// When a person pinned it, if it is pinned.
    #[serde(default)]
    pub pinned_at: Option<String>,
    #[serde(default)]
    pub subject: Option<WorkflowRunSubject>,
    /// The thread whose agent started it, and is told when it ends or needs a
    /// person. `None` when a person or a schedule started it.
    #[serde(default)]
    pub coordinator: Option<WorkflowThread>,
    pub status: WorkflowRunStatus,
    /// Why it is paused or how it ended, for a person.
    #[serde(default)]
    pub detail: Option<String>,
    #[serde(default)]
    pub waits_on: Option<WorkflowWait>,
    /// The steps it is at, by name: under way, waiting for their turn, or
    /// failed until it is resumed. Empty once it has ended.
    pub current_steps: Vec<String>,
    /// How many times in a row a failing step has paused it.
    pub pauses: u32,
    /// The server no longer has its version of the template, so it cannot go
    /// on until a server that does runs it. A run of a definition keeps that,
    /// and never retires.
    pub retired: bool,
    /// Names the content of the definition it follows to its end, whatever
    /// becomes of that. `None` for a run of one of the server's own templates.
    #[serde(default)]
    pub definition_hash: Option<String>,
    /// When a paused run is resumed without anyone asking. `None` when it
    /// waits for a person.
    #[serde(default)]
    pub resumes_at: Option<String>,
    pub started_at: String,
    pub updated_at: String,
    #[serde(default)]
    pub ended_at: Option<String>,
}

/// Every run that has not ended, those that have and are pinned, the newest of
/// the others that have, and what they ask.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowRunsSnapshot {
    pub revision: u64,
    /// The templates a run can be started from, with every version of each.
    pub workflows: Vec<WorkflowTemplate>,
    /// The runs that have not ended, the newest first, then those that have and
    /// are pinned, then the first page of the others that have, each with the
    /// last to end first.
    pub runs: Vec<WorkflowRun>,
    /// Where the page after goes on ([`WORKFLOW_HISTORY`]). `None` when `runs`
    /// holds every run.
    #[serde(default)]
    pub history: Option<WorkflowHistoryCursor>,
    /// The revision at which a run that had ended was last pinned, unpinned,
    /// renamed or deleted. What a client read before it of the runs that are
    /// not in `runs` may no longer be so. 0 when none ever was.
    #[serde(default)]
    pub history_revision: u64,
    /// The open questions, the first asked first.
    pub questions: Vec<WorkflowQuestion>,
}

/// The last run of a page of history. The page after starts behind it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowHistoryCursor {
    pub ended_at: String,
    pub run_id: WorkflowRunId,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowHistoryInput {
    /// The first page when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<WorkflowHistoryCursor>,
}

/// [`WORKFLOW_HISTORY_PAGE`] runs that have ended and are not pinned, the last
/// to end first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowHistoryPage {
    pub revision: u64,
    pub runs: Vec<WorkflowRun>,
    /// Where the page after goes on. `None` on the last page.
    #[serde(default)]
    pub next: Option<WorkflowHistoryCursor>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowRunRef {
    pub run_id: WorkflowRunId,
}

/// One run with the plan it follows and the steps it has come to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowRunDetail {
    pub revision: u64,
    pub run: WorkflowRun,
    /// `None` when the server can no longer build it, as when it lacks the
    /// run's version of the template.
    #[serde(default)]
    pub plan: Option<WorkflowPlan>,
    /// In the order they were last started. A step of the plan that is not here
    /// has not started, and never will once the run has ended.
    pub steps: Vec<WorkflowStep>,
    /// The worktrees it made for its agent steps, the first made first. They
    /// outlive the run, until a person removes them
    /// ([`REMOVE_WORKFLOW_WORKTREE`]).
    #[serde(default)]
    pub worktrees: Vec<WorkflowWorktree>,
    /// What an ended run produced, cut to what a page can show.
    #[serde(default)]
    pub result: Option<Value>,
}

/// The whole graph of a run, which is known before it starts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowPlan {
    /// The steps a run starts with, side by side when there are several.
    pub start: Vec<String>,
    pub steps: Vec<WorkflowPlanStep>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowPlanStep {
    /// Names the step in its run, as [`WorkflowStep::name`] does.
    pub name: String,
    pub kind: WorkflowStepKind,
    /// What an agent step runs on, or ran on once it has. `None` when an
    /// earlier step decides it and has not yet, or a start does and there is
    /// none, as in a definition's plan.
    #[serde(default)]
    pub model_selection: Option<ModelSelection>,
    /// What the step may do. `None` for a question, which does nothing, and
    /// from a server from before definitions.
    #[serde(default)]
    pub access: Option<WorkflowStepAccess>,
    /// Whether [`SET_WORKFLOW_STEP_AGENTS`] can give the step another agent
    /// now: it is an agent step of a run that has not come to it, or it waits
    /// for its first turn. `false` from a server without that method.
    #[serde(default)]
    pub agent_editable: bool,
    /// Why not, for an agent step of a run. `None` from a server without that
    /// method, and for the plan of a run that has not started.
    #[serde(default)]
    pub agent_lock: Option<WorkflowAgentLock>,
    /// What an ask step asks.
    #[serde(default)]
    pub question: Option<WorkflowPlanQuestion>,
    /// Set when the step works through a list, with one agent for each item,
    /// and on each of the steps that does one of them.
    #[serde(default)]
    pub fan_out: Option<WorkflowFanOut>,
    /// Where the run goes from here. One path, or one for each outcome the plan
    /// tells apart.
    pub next: Vec<WorkflowPath>,
}

/// A list a workflow has one agent work on each item of. How long it is is known
/// once an earlier step has produced it: the plan has one step for all of it
/// before that, and one for each of its workers from then on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowFanOut {
    /// The step that works through the list, by its name in the workflow. Its
    /// workers have it in common.
    pub step: String,
    /// Which of the workers this step is, from 1 in the order of the list.
    /// `None` for the step that stands for all of them.
    #[serde(default)]
    pub worker: Option<u32>,
    /// How many workers there can be.
    pub most: u32,
    /// How many of them work at once, where the workflow says so. The server
    /// can let fewer.
    #[serde(default)]
    pub at_once: Option<u32>,
}

/// What a step may do, for a person to know before a run starts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowStepAccess {
    /// The access mode its agent works in. `None` for work the server does
    /// itself, and when an earlier step decides it.
    #[serde(default)]
    pub runtime_mode: Option<String>,
    /// The run's own worktree its agent works in, by the plan's name for it.
    /// `None` for the project's own folder. For a step that stands for several
    /// workers ([`WorkflowFanOut`]), each of them has one to itself, named for
    /// the step and the worker's number.
    #[serde(default)]
    pub worktree: Option<String>,
    /// Whether it may send something where others see it, so a schedule or an
    /// agent starts its workflow only when the user's settings let it
    /// ([`WorkflowAutonomy`](crate::server::WorkflowAutonomy)). An agent's step
    /// does so without a person being asked then. Work the server does itself
    /// comes right after a question whose answer confirms what is sent, which
    /// the same settings can answer, and otherwise only reads.
    pub publishes: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowPlanQuestion {
    /// `None` until the steps it is written from have completed.
    #[serde(default)]
    pub title: Option<String>,
    pub choices: Vec<WorkflowChoice>,
}

/// A way a run goes on from a step.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowPath {
    /// The outcome that takes it, such as the choice a person made. `None` for
    /// the only path, or for the one every other outcome takes.
    #[serde(default)]
    pub when: Option<String>,
    /// The steps it starts, side by side when there are several. A step that
    /// several paths lead to joins those that run at the same time.
    pub steps: Vec<String>,
    /// How the run ends here, when it starts none.
    #[serde(default)]
    pub ends: Option<WorkflowRunStatus>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowStepKind {
    /// Work the server does itself.
    Step,
    /// Waiting for something outside the server, such as a pull request's
    /// checks.
    Wait,
    /// An agent's turn in a thread.
    Agent,
    /// A question to a person.
    Ask,
    Sleep,
    Queue,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowStepStatus {
    /// Waiting for a place among the steps the server lets work at once.
    Queued,
    Running,
    Completed,
    Failed,
    /// The server lost sight of it before learning how it ended, so a person
    /// checks what it did before it is run again.
    Interrupted,
    #[serde(other)]
    Unknown,
}

/// A step the run has come to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowStep {
    pub name: String,
    pub kind: WorkflowStepKind,
    pub status: WorkflowStepStatus,
    /// How many times it has been started. The latest is the one that counts.
    pub attempts: u32,
    /// For a person: why it failed or was interrupted, or why the reply of a
    /// completed agent step may stop short.
    #[serde(default)]
    pub detail: Option<String>,
    /// While it waits for a place, how many asked before it.
    #[serde(default)]
    pub ahead: Option<u32>,
    #[serde(default)]
    pub thread: Option<WorkflowThread>,
    /// What it produced, cut to what a page can show: an agent's reply, or the
    /// step's value. The thread holds the whole reply.
    #[serde(default)]
    pub result: Option<Value>,
    /// What an agent said in closing, when its result is data and not that
    /// reply.
    #[serde(default)]
    pub said: Option<String>,
    /// How an ask step's question ended.
    #[serde(default)]
    pub decision: Option<WorkflowDecision>,
    pub started_at: String,
    #[serde(default)]
    pub ended_at: Option<String>,
}

/// A thread of a run: one an agent step works in, or its coordinator.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowThread {
    pub thread_id: ThreadId,
    /// The linked environment it is in. `None` for the run's own server.
    #[serde(default)]
    pub environment_id: Option<String>,
}

/// A Git worktree a run made for its agent steps, apart from the project's own
/// folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowWorktree {
    /// Names it in its run.
    pub key: String,
    pub state: WorkflowWorktreeState,
    pub project_id: ProjectId,
    /// The folder on the server.
    pub path: String,
    pub branch: String,
    /// The branch, tag or commit it started from, as the run named it.
    pub base_ref: String,
    /// The commit that was then.
    pub base_commit: String,
    /// The steps that worked in it, by name.
    pub steps: Vec<String>,
}

/// What there is of a worktree.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowWorktreeState {
    /// The server is making it, or was cut short while it did.
    Making,
    /// It is whole.
    Kept,
    /// Only part of it was made, and the run made another instead.
    Unfinished,
    /// It was removed. Its branch is still there, since Git does not see it
    /// merged.
    BranchKept,
    /// It was removed with its branch.
    Removed,
    #[serde(other)]
    Unknown,
}

/// An open question.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowQuestion {
    pub run_id: WorkflowRunId,
    /// The ask step's name.
    pub name: String,
    /// This asking of the question. A decision names it, so one made on an
    /// earlier asking is refused as stale.
    pub question_id: WorkflowQuestionId,
    pub title: String,
    #[serde(default)]
    pub text: Option<String>,
    pub choices: Vec<WorkflowChoice>,
    /// The steps whose work bears on it, for the person to read first.
    pub references: Vec<WorkflowReference>,
    pub asked_at: String,
    /// When it ends unanswered. `None` when it waits for as long as it takes.
    #[serde(default)]
    pub deadline: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowChoice {
    /// What an answer names.
    pub value: String,
    #[serde(default)]
    pub description: Option<String>,
    /// An answer that picks it must give a reason.
    #[serde(default)]
    pub require_reason: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowReference {
    pub step: String,
    #[serde(default)]
    pub thread: Option<WorkflowThread>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowDecisionOutcome {
    Answered,
    /// Ended unanswered by a person.
    Withdrawn,
    /// Ended unanswered at its deadline.
    Expired,
    #[serde(other)]
    Unknown,
}

/// How a question ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowDecision {
    pub outcome: WorkflowDecisionOutcome,
    #[serde(default)]
    pub choice: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
    /// The client that decided it, by name.
    #[serde(default)]
    pub by: Option<String>,
    /// No person did: the server went on by itself, as the user's settings let
    /// it ([`WorkflowAutonomy`](crate::server::WorkflowAutonomy)).
    #[serde(default)]
    pub automatic: bool,
    pub at: String,
}

/// What a template needs to build a run's plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowPlanInput {
    pub workflow: String,
    pub version: u32,
    /// The template's own inputs by name. The server refuses any other.
    pub input: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowStartInput {
    pub workflow: String,
    pub version: u32,
    /// The template's own inputs by name. The server refuses any other.
    pub input: Map<String, Value>,
    /// Names this start. Sent again, as after a lost connection, it is the
    /// same run.
    pub idempotency_key: String,
    /// Cut to 200 characters. Absent or blank, the run takes the name of what it is about.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowStartResult {
    pub run_id: WorkflowRunId,
    /// `false` when an earlier start under the same key had made the run.
    pub started: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowPauseResult {
    /// `false` when the run was paused already. One that would have gone on by
    /// itself waits for a person all the same.
    pub paused: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowResumeResult {
    /// `false` when the run was not paused, as after someone else resumed it.
    pub resumed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowCancelInput {
    pub run_id: WorkflowRunId,
    /// Cancels only while this question is the open one, for a person who
    /// decides on it that the run should not go on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub question: Option<WorkflowQuestionRef>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowPinInput {
    pub run_id: WorkflowRunId,
    pub pinned: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowRenameInput {
    pub run_id: WorkflowRunId,
    /// Empty for the title it was started with.
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowQuestionRef {
    pub name: String,
    pub question_id: WorkflowQuestionId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowAnswerInput {
    pub run_id: WorkflowRunId,
    pub name: String,
    pub question_id: WorkflowQuestionId,
    pub choice: String,
    /// At most 2,000 characters are kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowWithdrawInput {
    pub run_id: WorkflowRunId,
    pub name: String,
    pub question_id: WorkflowQuestionId,
    /// At most 2,000 characters are kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowWorktreeRef {
    pub run_id: WorkflowRunId,
    pub key: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowErrorReason {
    /// Workflows are turned off on the server.
    Off,
    /// The request cannot be done as it was made, such as an input that is
    /// missing, too long or not the template's.
    Invalid,
    /// The template, its definition, the project, the provider, the run, its
    /// worktree or the trigger is not on the server.
    NotFound,
    /// The run has ended, so it cannot change.
    Ended,
    /// The question was asked again, or the trigger, a step's agent or the
    /// draft of a definition was changed, since the client read it.
    Stale,
    /// A step whose agent was to change has started, so it keeps the one it
    /// has.
    Started,
    /// The question was decided already; [`WorkflowRequestError::decision`]
    /// says how.
    Decided,
    /// The worktree stays: a step may still need it, someone works in it,
    /// something in it would be lost, or it is no longer surely the run's.
    Kept,
    /// The server could not do it. Trying again may help.
    Failed,
    #[serde(other)]
    Unknown,
}

/// Why a workflow method did nothing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "_tag")]
pub struct WorkflowRequestError {
    /// For a person: what went wrong and what to do next.
    pub message: String,
    pub reason: WorkflowErrorReason,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision: Option<Box<WorkflowDecision>>,
}
