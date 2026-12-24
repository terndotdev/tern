//! Which agent works on each step of a run, as a person changes it while the
//! run goes on.
//!
//! - A step that has not started yet takes another agent with
//!   [`SET_WORKFLOW_STEP_AGENTS`], and one that failed or was interrupted with
//!   [`RETRY_WORKFLOW_STEPS`], which also has the run go on.
//!   [`WorkflowPlanStep::agent_editable`](super::WorkflowPlanStep::agent_editable)
//!   and [`agent_lock`](super::WorkflowPlanStep::agent_lock) say which a step
//!   takes now.
//! - A change is of the one step it names. Another step of the plan that has
//!   the same agent keeps it unless the change names that step too.
//! - A server that has these methods gives each agent step of a run one of the
//!   two fields, so a client that finds neither offers no change, and no
//!   [`PAUSE_WORKFLOW_RUN`](super::PAUSE_WORKFLOW_RUN) either.
//!
//! upstream has no such change, so all of this is tern's own.

use serde::{Deserialize, Serialize};

use crate::ids::WorkflowRunId;
use crate::shell::ModelSelection;

/// Takes a [`WorkflowStepAgentsInput`] and has steps that have not started yet
/// done by other agents. All of its changes are made or none is: it is refused
/// as `started` when one of the steps has started, and as `stale` when one has
/// another agent than the client expected.
pub const SET_WORKFLOW_STEP_AGENTS: &str = "workflows.setStepAgents";

/// Takes a [`WorkflowStepAgentsInput`] whose steps all failed or were
/// interrupted: the paused run goes on, and each of them runs again with the
/// agent the change gives it. It is refused as [`SET_WORKFLOW_STEP_AGENTS`]
/// is, and as `started` once the run goes on already. Every other step that
/// failed runs again with the agent it had, as after
/// [`RESUME_WORKFLOW_RUN`](super::RESUME_WORKFLOW_RUN).
pub const RETRY_WORKFLOW_STEPS: &str = "workflows.retryWithAgents";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowStepAgentsInput {
    pub run_id: WorkflowRunId,
    /// At least one, and no two of the same step.
    pub changes: Vec<WorkflowStepAgentChange>,
}

/// Another agent for one step.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowStepAgentChange {
    pub step: String,
    /// What the client read as the step's
    /// [`WorkflowPlanStep::model_selection`](super::WorkflowPlanStep::model_selection),
    /// `null` included, so a change someone else made since is not lost.
    #[serde(deserialize_with = "Option::deserialize")]
    pub expected: Option<ModelSelection>,
    /// `null` for the agent its plan gives it.
    #[serde(deserialize_with = "Option::deserialize")]
    pub model_selection: Option<ModelSelection>,
}

/// Why a step's agent cannot be changed with [`SET_WORKFLOW_STEP_AGENTS`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowAgentLock {
    /// Its agent is at work.
    Running,
    Completed,
    /// It has started before, and waits for a place to go on with the agent it
    /// has.
    Retrying,
    /// It failed or was interrupted. [`RETRY_WORKFLOW_STEPS`] runs it again
    /// with another agent.
    Failed,
    /// The run has ended.
    Ended,
    #[serde(other)]
    Unknown,
}
