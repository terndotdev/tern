//! What the page of the workflows is given of a server, and with it the bar over the
//! conversation of a step.

use tern_core::Unique;

/// Which server something is of. Another one can have a workflow of the same name, and a
/// run or a schedule of the same id when one of the two took in a backup of the other.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkflowsOf {
    /// One following of the server: paired again it is another.
    pub followed: Unique,
    /// Which one is at its address, once it said.
    pub environment: Option<String>,
}
