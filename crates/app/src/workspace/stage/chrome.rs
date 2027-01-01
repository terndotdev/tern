//! The window's own frame: where its focus falls back to, and what it hears of
//! itself.

use std::rc::Rc;

use gpui_kit::component::input::InputState;
use gpui_kit::{Entity, FocusHandle, Subscription};
use tern_connections::servers::ServerKey;
use tern_connections_view::connect::Fields;
use tern_connections_view::presence::Watcher;
use tern_panel_view::docks::Docks;
use tern_sidebar_view::list::SidebarList;
use tern_thread_panel_view::card::Card;

use crate::workspace::app_menu;
use crate::workspace::text_selection::TextPanes;

/// The sidebar's. What it lists, by what and what is picked there is in the state.
pub(in crate::workspace) struct Sidebar {
    /// How far it is scrolled, and the rows it draws.
    pub(in crate::workspace) list: SidebarList<ServerKey>,
    /// The field of the search. The state hears of each change of it.
    pub(in crate::workspace) search: Entity<InputState>,
    /// Holds focus after a press on the sidebar, so Cmd-F searches the threads and the
    /// rename key renames the selected one.
    pub(in crate::workspace) focus: FocusHandle,
    /// Its width while its edge is dragged, until the drag ends.
    pub(in crate::workspace) dragged_width: Option<f32>,
    pub(in crate::workspace) _search_changes: [Subscription; 2],
}

pub(in crate::workspace) struct Chrome {
    /// Holds focus when no field does, so shortcuts still reach the workspace.
    pub(in crate::workspace) focus_handle: FocusHandle,
    /// How the window is, which each backend reports to its server. It is no
    /// part of the state, as it hears of every move of the pointer, and each
    /// input draws the window again.
    pub(in crate::workspace) presence: Watcher,
    /// The connect form's. What it says and does is in the state.
    pub(in crate::workspace) connect_fields: Fields,
    pub(in crate::workspace) sidebar: Sidebar,
    /// The thread panel's, which closes its popover a moment after the pointer left it.
    /// Whether the panel is open is in the state.
    pub(in crate::workspace) thread_card: Entity<Card>,
    /// How the panel and the terminal drawer were laid out last, and the size previewed
    /// as an edge of theirs is dragged.
    pub(in crate::workspace) docks: Docks,
    /// The application menu that tern draws itself, while it is open.
    pub(in crate::workspace) app_menu: Option<app_menu::Open>,
    /// Which pane the window's selected text is in.
    pub(in crate::workspace) text_panes: Rc<TextPanes>,
    /// The state hears what has an alert that the user has not seen, and what they muted.
    pub(in crate::workspace) _alert_changes: [Subscription; 2],
    pub(in crate::workspace) _window_activation: Subscription,
    /// The preferences, of which the language is one.
    pub(in crate::workspace) _language_changes: Subscription,
    pub(in crate::workspace) _focus_lost: Subscription,
    /// Runs where an update of the window ends: the views hear of what is new, and what
    /// the user sees now needs no alert.
    pub(in crate::workspace) _update_ends: Subscription,
}
