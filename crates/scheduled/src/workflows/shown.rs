//! What the page of the workflows is given of a server, and with it the bar over the
//! conversation of a step.

use std::collections::HashSet;

use tern_core::{Shared, Shell, Unique};
use tern_protocol::ids::{ThreadId, WorkflowRunId};
use tern_protocol::server::WorkflowAutonomy;

use super::sidebar::Folds;
use super::state::Workflows;
use crate::coordination::Coordination;

/// Which server something is of. Another one can have a workflow of the same name, and a
/// run or a schedule of the same id when one of the two took in a backup of the other.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkflowsOf {
    /// One following of the server: paired again it is another.
    pub followed: Unique,
    /// Which one is at its address, once it said.
    pub environment: Option<String>,
}

/// The large parts are compared by when they were changed, not by what is in them.
#[derive(Debug, Clone, PartialEq)]
pub struct ShownWorkflows {
    pub of: WorkflowsOf,
    pub workflows: Shared<Workflows>,
    pub coordination: Shared<Coordination>,
    /// The threads that the steps of its runs work in, with all its projects.
    pub steps: Shared<Shell>,
    /// The runs the app tells nothing of.
    pub muted: Shared<HashSet<WorkflowRunId>>,
    /// Whether the server starts runs and goes on with them, which is its setting.
    pub is_on: bool,
    /// What its workflows do without a person, which are its settings too. As little as
    /// there is where the server does not say.
    pub autonomy: WorkflowAutonomy,
    /// The thread on screen, or under the page.
    pub thread: Option<ThreadId>,
    /// What of the list the user folded, which outlasts the page.
    pub folds: Folds,
}
