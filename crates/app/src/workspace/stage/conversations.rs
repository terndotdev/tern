//! The conversations, whose rows and fields need GPUI. Which thread the main one is of,
//! the state says.

use gpui_kit::{Entity, Subscription};

use crate::thread_view::ThreadView;

pub(in crate::workspace) struct Conversations {
    /// That of the thread or the new thread on screen.
    pub(in crate::workspace) main: Entity<ThreadView>,
    pub(in crate::workspace) _main_events: Subscription,
    /// Keeps the tabs of the changes and the files on what its turns did, until the panel
    /// is in the state.
    pub(in crate::workspace) _main_changes: Subscription,
}
