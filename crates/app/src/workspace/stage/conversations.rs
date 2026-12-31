//! The conversations, whose rows and fields need GPUI. Which thread the main one is of,
//! the state says.

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;

use gpui_kit::{Bounds, Entity, Pixels, Subscription};
use tern_protocol::ids::ThreadId;
use tokio::sync::oneshot;

use super::Pictures;
use crate::state::Pane;
use crate::thread_view::{SideChatDraft, ThreadView};

/// Who asked for a side chat.
pub(in crate::workspace) enum Asker {
    /// The user, with the question it is to take first. Boxed: it is much larger than the
    /// other.
    User(Box<SideChatDraft>),
    /// An agent, which hears whether it opened. It hears that the window is on another
    /// server when this is dropped.
    Agent(oneshot::Sender<Result<(), String>>),
}

pub(in crate::workspace) struct Conversations {
    /// That of the thread or the new thread on screen.
    pub(in crate::workspace) main: Entity<ThreadView>,
    /// That in the panel beside it: of a side chat, a subagent or a new subagent, as
    /// the tab there says.
    pub(in crate::workspace) beside: Entity<ThreadView>,
    /// Who waits for a side chat that is on its way, by the side chat. The state says when
    /// that ends, and has no use for what they wait with.
    pub(in crate::workspace) askers: HashMap<ThreadId, Asker>,
    /// What the state has of the files of their composers.
    pub(in crate::workspace) pictures: Pictures,
    /// Where that and the pinned card beside it were last laid out, in window coordinates,
    /// to tell whether the card fits.
    pub(in crate::workspace) area: Rc<Cell<Bounds<Pixels>>>,
    pub(in crate::workspace) _main_events: Subscription,
    pub(in crate::workspace) _beside_events: Subscription,
    /// Keeps the tabs of the changes and the files on what its turns did, until the panel
    /// is in the state.
    pub(in crate::workspace) _main_changes: Subscription,
}

impl Conversations {
    pub(in crate::workspace) fn of(&self, pane: Pane) -> &Entity<ThreadView> {
        match pane {
            Pane::Main => &self.main,
            Pane::Beside => &self.beside,
        }
    }

    /// Both, in the order the state names them.
    pub(in crate::workspace) fn views(&self) -> [Entity<ThreadView>; 2] {
        [self.main.clone(), self.beside.clone()]
    }
}
