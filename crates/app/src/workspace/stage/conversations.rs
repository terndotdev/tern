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
use crate::thread_view::ThreadView;
use crate::workspace::composers::At;

pub(in crate::workspace) struct Conversations {
    /// That of the thread or the new thread on screen.
    pub(in crate::workspace) main: Entity<ThreadView>,
    /// That in the panel beside it: of a side chat, a subagent or a new subagent, as
    /// the tab there says.
    pub(in crate::workspace) beside: Entity<ThreadView>,
    /// The agents that wait for a side chat on its way, by the side chat. Each hears once
    /// whether it opened, or that the window is on another server as this is dropped.
    pub(in crate::workspace) askers: HashMap<ThreadId, oneshot::Sender<Result<(), String>>>,
    /// Where their composers are, once the state said.
    pub(in crate::workspace) at: [Option<At>; 2],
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

    /// Where the composer of `pane` is.
    pub(in crate::workspace) fn at(&mut self, pane: Pane) -> &mut Option<At> {
        let [main, beside] = &mut self.at;
        match pane {
            Pane::Main => main,
            Pane::Beside => beside,
        }
    }

    /// Both, in the order the state names them.
    pub(in crate::workspace) fn views(&self) -> [Entity<ThreadView>; 2] {
        [self.main.clone(), self.beside.clone()]
    }
}
