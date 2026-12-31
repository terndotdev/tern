//! The pickers, whose lists and fields need GPUI. What can be picked, and which of them is
//! open, the state says.

use gpui_kit::{Entity, FocusHandle};
use tern_git_view::branch_toolbar::BranchToolbar;
use tern_providers::controls::Controls;
use tern_providers_view::model_picker::ModelPicker;

use crate::state::PlaceId;
use crate::workspace::Target;
use crate::workspace::workflows::agent_picker::PickedStep;

pub(in crate::workspace) struct Pickers {
    /// Where a new thread works and on which branch.
    pub(in crate::workspace) branches: Entity<BranchToolbar>,
    /// The model picker of the main composer.
    pub(in crate::workspace) model: Entity<ModelPicker>,
    /// That of the composer beside it.
    pub(in crate::workspace) beside_model: Entity<ModelPicker>,
    /// What the controls of the composer beside were last given, and of what, where the
    /// window was then. Until what that composer sends to is in the state, the window works
    /// it out.
    pub(in crate::workspace) beside: Option<(PlaceId, Target, Controls)>,
    /// The model picker of the step picked on the Workflows page.
    pub(in crate::workspace) step_agent: Entity<ModelPicker>,
    /// The step that one was last given its asks for.
    pub(in crate::workspace) step: Option<PickedStep>,
    /// The main composer's mode control, which a shortcut opens.
    pub(in crate::workspace) mode_focus: FocusHandle,
    /// Where the focus was before a shortcut opened a picker, to go back to as it closes.
    pub(in crate::workspace) focus_before: Option<FocusHandle>,
}
