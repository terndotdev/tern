//! The tool panel and the terminal drawer beside the conversation, which
//! [`tern_panel_view::docks`] lays out, and where the keys go once one of
//! them is put away.

use std::collections::HashSet;

use tern_core::panel::owners::Owner;
use tern_panel_view::docks::{self, Docks, Host, Layout, Shown};
use tern_panel_view::placement::sizes::{Beside, Page, SizedBy, TabKind};
use tern_panel_view::placement::{PanelLayouts, PanelMode};
use tern_protocol::ids::ThreadId;

use super::*;

#[cfg(test)]
mod tests;

impl Workspace {
    pub(super) fn dock_hides_conversation(&self, cx: &App) -> bool {
        let panels = prefs::get(cx).panels;
        let tools_fill =
            self.panel().tabs().is_shown() && panels.tools.mode == PanelMode::Maximized;
        let drawer_fill = self.drawer_is_open() && panels.terminal.mode == PanelMode::Maximized;
        tools_fill || drawer_fill
    }

    /// Whether the tool panel has a place on screen: beside the conversation,
    /// or beside a page of pull requests or issues that opened it.
    pub(super) fn tool_panel_has_room(&self) -> bool {
        self.settings.is_none()
            && (!self.page_shows() || (self.listing.is_some() && self.listing_panel_shown()))
    }

    pub(super) fn focus_after_collapse(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(listing) = &self.listing {
            listing.focus(window, cx);
        } else if self.dock_hides_conversation(cx) {
            window.focus(&self.stage.chrome.focus_handle, cx);
        } else {
            self.stage
                .conversations
                .main
                .update(cx, |view, cx| view.focus_composer(window, cx));
        }
    }

    pub(super) fn arrange_docks(
        &mut self,
        tools: bool,
        terminal: bool,
        window: &Window,
        cx: &App,
    ) -> Layout {
        let sidebar = if self.sidebar_hidden {
            0.
        } else {
            self.sidebar_width(window, cx)
        };
        let sized_by = self.sized_by();
        let panels = prefs::panels_sized_by(&sized_by, cx);
        let shown = Shown {
            tools,
            terminal,
            page: match (&self.listing, &self.workflows) {
                (Some(_), _) => Some(docks::LISTING_WIDTH),
                (None, workflows) => workflows.as_ref().map(|_| docks::MAIN_WIDTH),
            },
            sized_by,
        };
        self.stage
            .chrome
            .docks
            .arrange(shown, sidebar, panels, window, cx)
    }

    /// The thread on screen, or the new one, as the panel's sizes name it.
    fn beside_thread(&self) -> Beside {
        let Some(server) = self.servers().active_key() else {
            return Beside::Nothing;
        };
        let server = server.origin().to_owned();
        match self.state.panel_owner() {
            Owner::Nothing => Beside::Nothing,
            Owner::Thread(thread) => Beside::Thread {
                server,
                thread: thread.clone(),
                opened_from: self.panel().opened_from().cloned(),
            },
            Owner::Draft(project) => Beside::NewThread {
                server,
                project: project.clone(),
            },
        }
    }

    /// Drops the panel's sizes beside the threads and projects that are gone
    /// from the server at `from`, which has the threads `present`.
    pub(super) fn drop_gone_panel_sizes(
        &self,
        from: &ServerKey,
        present: &HashSet<ThreadId>,
        cx: &mut App,
    ) {
        let Some(server) = self.servers().get(from) else {
            return;
        };
        let projects = &server.shell().projects;
        // It can be one the thread list never had.
        let on_screen = self.beside_thread();
        let stays = |beside: &Beside| match beside {
            Beside::Nothing | Beside::Page(_) => true,
            Beside::Thread {
                server,
                thread,
                opened_from,
            } => {
                server != from.origin()
                    || present.contains(thread)
                    || (opened_from.as_ref()).is_some_and(|parent| present.contains(parent))
                    || beside.is_same(&on_screen)
            }
            Beside::NewThread { server, project } => {
                server != from.origin() || projects.iter().any(|row| row.id == *project)
            }
        };
        prefs::update_panel_sizes(|sizes| sizes.retain(stays), cx);
    }
}

impl Host for Workspace {
    fn docks(&self) -> &Docks {
        &self.stage.chrome.docks
    }

    fn docks_mut(&mut self) -> &mut Docks {
        &mut self.stage.chrome.docks
    }

    fn sized_by(&self) -> SizedBy {
        let beside = match (&self.listing, &self.workflows) {
            (Some(listing), _) => Beside::Page(match listing.kind() {
                listings::ListingKind::Pulls => Page::PullRequests,
                listings::ListingKind::Issues => Page::Issues,
            }),
            (None, Some(_)) => Beside::Page(Page::Workflows),
            (None, None) => self.beside_thread(),
        };
        SizedBy::new(beside, self.panel().tabs().active().map(TabKind::of))
    }

    fn panel_layouts(&self, cx: &App) -> PanelLayouts {
        prefs::panels_sized_by(&self.sized_by(), cx)
    }

    fn change_panel_layouts(
        &mut self,
        change: impl FnOnce(&mut PanelLayouts),
        cx: &mut Context<Self>,
    ) {
        prefs::update_panels_sized_by(&self.sized_by(), change, cx);
    }
}
