//! The views of terminals. Which there are, the state says.

use std::collections::HashMap;
use std::hash::Hash;

use gpui_kit::{App, Entity, Focusable as _, Subscription, Window};
use tern_terminal_view::TerminalView;

use crate::state::{Refocus, SetupTerminalId, TerminalId};

pub(in crate::workspace) struct Terminals {
    views: Views<TerminalId>,
    /// Those in which an agent is set up.
    pub(in crate::workspace) setup: Views<SetupTerminalId>,
    /// Where the keys go next. Who has the window gives them at once. As a shell
    /// ends by itself there is none, so the next frame that shows the conversation's
    /// place does.
    pub(in crate::workspace) refocus: Option<Refocus>,
}

/// A view for each terminal, and what follows its events.
pub(in crate::workspace) struct Views<Id>(HashMap<Id, (Entity<TerminalView>, Subscription)>);

impl<Id: Copy + Eq + Hash> Views<Id> {
    /// Drops the views of all but `open`, and gives those of them that have none
    /// yet.
    pub(in crate::workspace) fn keep(&mut self, mut open: Vec<Id>) -> Vec<Id> {
        self.0.retain(|id, _| open.contains(id));
        open.retain(|id| !self.0.contains_key(id));
        open
    }

    pub(in crate::workspace) fn insert(
        &mut self,
        id: Id,
        view: Entity<TerminalView>,
        events: Subscription,
    ) {
        self.0.insert(id, (view, events));
    }

    pub(in crate::workspace) fn view(&self, id: Id) -> Option<&Entity<TerminalView>> {
        self.0.get(&id).map(|(view, _)| view)
    }
}

impl Terminals {
    pub(in crate::workspace) fn new() -> Self {
        Self {
            views: Views(HashMap::new()),
            setup: Views(HashMap::new()),
            refocus: None,
        }
    }

    pub(in crate::workspace) fn keep(&mut self, open: Vec<TerminalId>) -> Vec<TerminalId> {
        self.views.keep(open)
    }

    pub(in crate::workspace) fn insert(
        &mut self,
        id: TerminalId,
        view: Entity<TerminalView>,
        events: Subscription,
    ) {
        self.views.insert(id, view, events);
    }

    pub(in crate::workspace) fn view(&self, id: TerminalId) -> Option<&Entity<TerminalView>> {
        self.views.view(id)
    }

    /// The terminal that has the keys.
    pub(in crate::workspace) fn focused(&self, window: &Window, cx: &App) -> Option<TerminalId> {
        let mut views = self.views.0.iter();
        let has_focus = |view: &Entity<TerminalView>| {
            let focus = view.read(cx).focus_handle(cx);
            focus.contains_focused(window, cx)
        };
        views
            .find(|(_, (view, _))| has_focus(view))
            .map(|(id, _)| *id)
    }
}
