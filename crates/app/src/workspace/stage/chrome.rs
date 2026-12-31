//! The window's own frame: where its focus falls back to, and what it hears of
//! itself.

use gpui_kit::{Entity, FocusHandle, Subscription};
use tern_connections_view::connect::Fields;
use tern_connections_view::presence::Watcher;
use tern_panel_view::docks::Docks;
use tern_thread_panel_view::card::Card;

pub(in crate::workspace) struct Chrome {
    /// Holds focus when no field does, so shortcuts still reach the workspace.
    pub(in crate::workspace) focus_handle: FocusHandle,
    /// How the window is, which each backend reports to its server. It is no
    /// part of the state, as it hears of every move of the pointer, and each
    /// input draws the window again.
    pub(in crate::workspace) presence: Watcher,
    /// The connect form's. What it says and does is in the state.
    pub(in crate::workspace) connect_fields: Fields,
    /// The thread panel's, which closes its popover a moment after the pointer left it.
    /// Whether the panel is open is in the state.
    pub(in crate::workspace) thread_card: Entity<Card>,
    /// How the panel and the terminal drawer were laid out last, and the size previewed
    /// as an edge of theirs is dragged.
    pub(in crate::workspace) docks: Docks,
    pub(in crate::workspace) _window_activation: Subscription,
    /// The preferences, of which the language is one.
    pub(in crate::workspace) _language_changes: Subscription,
    pub(in crate::workspace) _focus_lost: Subscription,
    /// Runs where an update of the window ends: the views hear of what is new, and what
    /// the user sees now needs no alert.
    pub(in crate::workspace) _update_ends: Subscription,
}
