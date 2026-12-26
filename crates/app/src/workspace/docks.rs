//! The tool panel and the terminal drawer beside the conversation, which
//! [`tern_panel_view::docks`] lays out, and where the keys go once one of
//! them is put away.

use tern_panel_view::docks::{self, Docks, Host, Layout, Shown};
use tern_panel_view::placement::{PanelLayouts, PanelMode};

use super::*;

impl Workspace {
    pub(super) fn dock_hides_conversation(&self, cx: &App) -> bool {
        let panels = prefs::get(cx).panels;
        let tools_fill = self.panel.tabs.is_shown() && panels.tools.mode == PanelMode::Maximized;
        let drawer_fill = self.drawer_is_open() && panels.terminal.mode == PanelMode::Maximized;
        tools_fill || drawer_fill
    }

    pub(super) fn focus_after_collapse(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(listing) = &self.listing {
            listing.focus(window, cx);
        } else if self.dock_hides_conversation(cx) {
            window.focus(&self.focus_handle, cx);
        } else {
            self.thread_view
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
        let shown = Shown {
            tools,
            terminal,
            page: match (&self.listing, &self.workflows) {
                (Some(_), _) => Some(docks::LISTING_WIDTH),
                (None, workflows) => workflows.as_ref().map(|_| docks::MAIN_WIDTH),
            },
        };
        self.docks
            .arrange(shown, sidebar, prefs::get(cx).panels, window, cx)
    }
}

impl Host for Workspace {
    fn docks(&self) -> &Docks {
        &self.docks
    }

    fn docks_mut(&mut self) -> &mut Docks {
        &mut self.docks
    }

    fn panel_layouts(&self, cx: &App) -> PanelLayouts {
        prefs::get(cx).panels
    }

    fn change_panel_layouts(
        &mut self,
        change: impl FnOnce(&mut PanelLayouts),
        cx: &mut Context<Self>,
    ) {
        prefs::update_panels(change, cx);
    }
}
