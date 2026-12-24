//! Workflows that people and agents define as JSON files on the server
//! (`docs/workflow-definitions.md`), and how a person approves one.
//!
//! - What a definition's file holds is a draft. No run starts from it until a
//!   person approves its content by its hash, after which it is the next
//!   version of a [`WorkflowTemplate`](super::WorkflowTemplate). A later draft
//!   leaves the version before it in use until it is approved too.
//! - [`READ_WORKFLOW_DEFINITION`] has what a person decides by: the content,
//!   the steps it would run and what each may do.
//! - A server without these methods leaves
//!   `EnvironmentCapabilities::workflow_definitions` out.
//!
//! upstream's workflows are scripts, so all of this is tern's own.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::{WorkflowPlan, WorkflowTemplate};
use crate::ids::ThreadId;

/// Streams [`WorkflowDefinitionsSnapshot`]s, a whole one each time a
/// definition is saved, approved or removed over a connection. A file edited
/// by hand is seen with the next one.
pub const SUBSCRIBE_WORKFLOW_DEFINITIONS: &str = "workflows.subscribeDefinitions";

/// Takes a [`WorkflowDefinitionRef`] and returns the
/// [`WorkflowDefinitionDetail`].
pub const READ_WORKFLOW_DEFINITION: &str = "workflows.readDefinition";

/// Takes a [`WorkflowDraftInput`] and returns the [`WorkflowDefinitionDetail`]
/// it left. It is refused as `invalid` when no run could follow the
/// definition, with what is wrong with it, and as `stale` when the draft is
/// not the one it was made from.
pub const SAVE_WORKFLOW_DRAFT: &str = "workflows.saveDraft";

/// Takes a [`WorkflowApproveInput`] and returns the
/// [`WorkflowDefinitionDetail`] it left. It is refused as `stale` when the
/// draft does not have the hash named, and nothing is approved.
pub const APPROVE_WORKFLOW_DEFINITION: &str = "workflows.approveDefinition";

/// Takes a [`WorkflowDefinitionRef`]. The file and every approval go, and
/// nothing starts from the definition again. The runs it started go on. One
/// that is gone already is no failure. upstream's `workflows.deleteDefinition`
/// deletes a script, and is not this.
pub const REMOVE_WORKFLOW_DEFINITION: &str = "workflows.removeDefinition";

/// Every definition of the server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowDefinitionsSnapshot {
    pub revision: u64,
    /// By name.
    pub definitions: Vec<WorkflowDefinition>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowDefinitionStatus {
    /// Its file holds what no person approved, or what was changed since.
    Draft,
    /// Its file holds what was approved last.
    Approved,
    /// Its file holds nothing a run could follow;
    /// [`WorkflowDefinition::problem`] says why.
    Invalid,
    /// Its file is gone, and the version approved last is still in use.
    Missing,
    #[serde(other)]
    Unknown,
}

/// A definition as lists show it. An [`approved`](Self::approved) version is
/// in use whatever its [`status`](Self::status) says of the file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowDefinition {
    pub name: String,
    /// What a start and a run name it by: [`WorkflowTemplate::name`].
    pub workflow: String,
    #[serde(default)]
    pub title: Option<String>,
    pub status: WorkflowDefinitionStatus,
    /// For whoever wrote it.
    #[serde(default)]
    pub problem: Option<String>,
    /// Names what its file holds, `None` when that is gone. An approval names
    /// it, and so does a change of the draft.
    #[serde(default)]
    pub hash: Option<String>,
    /// Who saved the draft. `None` when it was written by hand.
    #[serde(default)]
    pub saved: Option<WorkflowDefinitionMark>,
    /// The version approved last. `None` until a person approves one.
    #[serde(default)]
    pub approved: Option<WorkflowApproval>,
}

/// Who did something with a definition, and when.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowDefinitionMark {
    /// The client a person did it with, by name.
    #[serde(default)]
    pub by: Option<String>,
    /// The thread of the agent that did it, when one did.
    #[serde(default)]
    pub thread_id: Option<ThreadId>,
    pub at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowApproval {
    /// What a start names. It goes up with each approval, and stays with the
    /// content it was given for.
    pub version: u32,
    pub hash: String,
    pub mark: WorkflowDefinitionMark,
}

/// A definition with all a person needs to approve it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowDefinitionDetail {
    pub revision: u64,
    pub definition: WorkflowDefinition,
    /// What its file holds. `None` when it is missing or invalid.
    #[serde(default)]
    pub draft: Option<WorkflowDefinitionContent>,
    /// What was approved last, to compare the draft with. `None` when it is
    /// the draft itself, or can no longer be used.
    #[serde(default)]
    pub approved: Option<WorkflowDefinitionContent>,
}

/// What a definition says, and what that comes to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowDefinitionContent {
    /// The whole of it, with every prompt.
    pub content: Map<String, Value>,
    /// Its inputs, its roles and what may start it. A draft has the version an
    /// approval would give it.
    pub template: WorkflowTemplate,
    /// Its steps, with what each may do
    /// ([`WorkflowPlanStep::access`](super::WorkflowPlanStep::access)) and the
    /// agents its roles have by themselves.
    pub plan: WorkflowPlan,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowDefinitionRef {
    /// [`WorkflowDefinition::name`].
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowDraftInput {
    /// The whole definition, which names itself.
    pub content: Map<String, Value>,
    /// The [`WorkflowDefinition::hash`] of the draft it was made from. Absent
    /// for a new definition.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub made_from: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowApproveInput {
    pub name: String,
    /// The [`WorkflowDefinition::hash`] of the draft the person read.
    pub hash: String,
}
