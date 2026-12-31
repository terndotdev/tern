//! The conversations, whose rows and fields need GPUI. Which thread the main one is of,
//! the state says.

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::{Bounds, Entity, Pixels, Subscription};

use crate::thread_view::ThreadView;

pub(in crate::workspace) struct Conversations {
    /// That of the thread or the new thread on screen.
    pub(in crate::workspace) main: Entity<ThreadView>,
    /// That in the panel beside it: of a side chat, a subagent or a new subagent, as
    /// the tab there says.
    pub(in crate::workspace) beside: Entity<ThreadView>,
    /// Where that and the pinned card beside it were last laid out, in window coordinates,
    /// to tell whether the card fits.
    pub(in crate::workspace) area: Rc<Cell<Bounds<Pixels>>>,
    pub(in crate::workspace) _main_events: Subscription,
    pub(in crate::workspace) _beside_events: Subscription,
    /// Keeps the tabs of the changes and the files on what its turns did, until the panel
    /// is in the state.
    pub(in crate::workspace) _main_changes: Subscription,
}
