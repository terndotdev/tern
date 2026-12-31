//! The views of terminals. Which there are, the state says.

use std::collections::HashMap;

use gpui_kit::{App, Entity, Focusable as _, Subscription, Window};
use tern_terminal_view::TerminalView;

use crate::state::TerminalId;

/// Where a terminal that ended showed, whose place another takes there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::workspace) enum Refocus {
    Drawer,
    Panel,
}

pub(in crate::workspace) struct Terminals {
    views: HashMap<TerminalId, (Entity<TerminalView>, Subscription)>,
    /// Set as the terminal on screen ends. The next frame that shows the
    /// conversation's place gives the keys to what took the terminal's.
    pub(in crate::workspace) refocus: Option<Refocus>,
}

impl Terminals {
    pub(in crate::workspace) fn new() -> Self {
        Self {
            views: HashMap::new(),
            refocus: None,
        }
    }

    /// Drops the views of all but `open`, and gives those of them that have none
    /// yet.
    pub(in crate::workspace) fn keep(&mut self, mut open: Vec<TerminalId>) -> Vec<TerminalId> {
        self.views.retain(|id, _| open.contains(id));
        open.retain(|id| !self.views.contains_key(id));
        open
    }

    pub(in crate::workspace) fn insert(
        &mut self,
        id: TerminalId,
        view: Entity<TerminalView>,
        events: Subscription,
    ) {
        self.views.insert(id, (view, events));
    }

    pub(in crate::workspace) fn view(&self, id: TerminalId) -> Option<&Entity<TerminalView>> {
        self.views.get(&id).map(|(view, _)| view)
    }

    /// The terminal that has the keys.
    pub(in crate::workspace) fn focused(&self, window: &Window, cx: &App) -> Option<TerminalId> {
        let mut views = self.views.iter();
        let has_focus = |view: &Entity<TerminalView>| {
            let focus = view.read(cx).focus_handle(cx);
            focus.contains_focused(window, cx)
        };
        views
            .find(|(_, (view, _))| has_focus(view))
            .map(|(id, _)| *id)
    }
}
