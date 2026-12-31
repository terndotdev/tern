//! What the panel beside the conversation needs GPUI for.

use gpui_kit::{Entity, FocusHandle, Subscription};
use tern_panel_view::launcher::Launcher;

pub(in crate::workspace) struct Panels {
    /// What the panel shows with no tab open, to pick what to open.
    pub(in crate::workspace) launcher: Entity<Launcher>,
    /// The menu of the "+" after the panel's tabs, and whether it is open.
    pub(in crate::workspace) add_menu: Entity<Launcher>,
    pub(in crate::workspace) add_menu_open: bool,
    pub(in crate::workspace) _launcher_events: [Subscription; 2],
    /// Holds focus in the panel when nothing in its tab does, so the panel's
    /// shortcuts, such as closing its tab, still reach it.
    pub(in crate::workspace) focus: FocusHandle,
    /// Holds focus after a press on a file the panel shows, so Cmd-F finds in it.
    pub(in crate::workspace) file_focus: FocusHandle,
    /// Set as another panel comes on screen, so focus the old one held goes to the
    /// workspace.
    pub(in crate::workspace) changed: bool,
    /// Whether the edge of the Files tab's tree is being dragged.
    pub(in crate::workspace) files_pane_dragged: bool,
}

impl Panels {
    pub(in crate::workspace) fn new(
        launcher: Entity<Launcher>,
        add_menu: Entity<Launcher>,
        launcher_events: [Subscription; 2],
        focus: FocusHandle,
        file_focus: FocusHandle,
    ) -> Self {
        Self {
            launcher,
            add_menu,
            add_menu_open: false,
            _launcher_events: launcher_events,
            focus,
            file_focus,
            changed: false,
            files_pane_dragged: false,
        }
    }
}
