//! The pickers, whose lists and fields need GPUI. What can be picked, the state says.

use gpui_kit::Entity;
use tern_git_view::branch_toolbar::BranchToolbar;

pub(in crate::workspace) struct Pickers {
    /// Where a new thread works and on which branch.
    pub(in crate::workspace) branches: Entity<BranchToolbar>,
}
