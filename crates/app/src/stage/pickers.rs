//! The pickers, whose lists and fields need GPUI. What can be picked, and which of them is
//! open, the state says.

use gpui_kit::{Entity, FocusHandle};
use tern_git_view::branch_toolbar::BranchToolbar;
use tern_providers_view::model_picker::ModelPicker;

use crate::state::Pane;

pub(crate) struct Pickers {
    /// Where a new thread works and on which branch.
    pub(crate) branches: Entity<BranchToolbar>,
    /// The model picker of the main composer.
    pub(crate) model: Entity<ModelPicker>,
    /// That of the composer beside it.
    pub(crate) beside_model: Entity<ModelPicker>,
    /// The model picker of the step picked on the Workflows page.
    pub(crate) step_agent: Entity<ModelPicker>,
    /// The main composer's mode control, which a shortcut opens.
    pub(crate) mode_focus: FocusHandle,
    /// Where the focus was before a shortcut opened a picker, to go back to as it closes.
    pub(crate) focus_before: Option<FocusHandle>,
}

impl Pickers {
    /// The model picker of the composer in `pane`.
    pub(crate) fn model_in(&self, pane: Pane) -> &Entity<ModelPicker> {
        match pane {
            Pane::Main => &self.model,
            Pane::Beside => &self.beside_model,
        }
    }
}
