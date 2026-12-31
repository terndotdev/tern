//! The Search tab: the text of the files in the folder of the thread on
//! screen, searched by its server, so a server on another machine searches
//! its own files.

use tern_core::RpcError;
use tern_core::panel::{PanelTab, ToolTab};
use tern_protocol::project::SearchContentsResult;

use tern_search_view::search_panel::{SearchEvent, SearchPanel};

use super::*;
use crate::state::{FileChange, Slot};

impl Workspace {
    /// Shows the Search tab with the cursor in its query, as Cmd-Shift-F
    /// does in upstream. Pressed again while the query has the cursor, it
    /// hides the tab.
    pub(super) fn toggle_project_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let tab = PanelTab::Tool(ToolTab::Search);
        if let Some(panel) = self.search_panel()
            && self.panel().tabs().is_active(&tab)
            && !self.panel().tabs().is_collapsed()
            && panel.read(cx).is_focused(window, cx)
        {
            self.close_panel_tab(&tab, cx);
            window.focus(&self.stage.chrome.focus_handle, cx);
            return;
        }
        if !self.place_project_search(self.panel().slot(), window, cx) {
            return;
        }
        self.sync_project_search(cx);
        if let Some(panel) = self.search_panel() {
            panel.update(cx, |panel, cx| panel.focus(window, cx));
        }
        cx.notify();
    }

    /// What the Search tab of the panel on screen shows, if it is open.
    pub(super) fn search_panel(&self) -> Option<&Entity<SearchPanel>> {
        let (panel, _) = self.views()?.project_search.as_ref()?;
        Some(panel)
    }

    /// Puts the Search tab in the panel at `slot`, for [`Self::sync_project_search`] to
    /// tell it what it searches. False when the user hid the tool.
    pub(super) fn place_project_search(
        &mut self,
        slot: Slot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let tab = PanelTab::Tool(ToolTab::Search);
        let search = &mut self.stage.panels.views_mut(slot).project_search;
        if search.is_none() {
            let panel = cx.new(|cx| SearchPanel::new(window, cx));
            let events = cx.subscribe(&panel, move |this, panel, event, cx| {
                this.search_event(slot, &panel, event, cx)
            });
            *search = Some((panel, events));
        }
        self.open_tab(slot, tab.clone(), cx);
        if !self.has_tab(slot, &tab) {
            // The user hid the tool.
            self.stage.panels.views_mut(slot).project_search = None;
            return false;
        }
        true
    }

    /// Tells the Search tab, if open, which folder to search: the thread's
    /// worktree or project folder, or the project a new thread starts in.
    pub(super) fn sync_project_search(&mut self, cx: &mut Context<Self>) {
        let Some(panel) = self.search_panel() else {
            return;
        };
        let folder = self
            .thread_folder()
            .or_else(|| self.state.draft_root().map(str::to_owned));
        panel.update(cx, |panel, cx| panel.set_folder(folder, cx));
    }

    /// Hands the answer to a search to the Search tab of the panel at `slot`, on screen or
    /// not, whose number for it is `ticket`.
    pub(super) fn contents_found(
        &mut self,
        slot: Slot,
        ticket: u64,
        result: Result<SearchContentsResult, RpcError>,
        cx: &mut Context<Self>,
    ) {
        let views = self.stage.panels.views(slot);
        if let Some((panel, _)) = views.and_then(|views| views.project_search.as_ref()) {
            panel.update(cx, |panel, cx| panel.receive(ticket, result, cx));
        }
    }

    /// Does what the Search tab of the panel at `slot` asks.
    fn search_event(
        &mut self,
        slot: Slot,
        panel: &Entity<SearchPanel>,
        event: &SearchEvent,
        cx: &mut Context<Self>,
    ) {
        match event {
            SearchEvent::Search(ticket, input) => {
                let search = FileChange::Search {
                    slot,
                    ticket: ticket.0,
                    input: input.clone(),
                };
                self.take(Input::Files(search), cx);
            }
            SearchEvent::Cancel => self.take(Input::Files(FileChange::StopSearch(slot)), cx),
            SearchEvent::Open(path, line) => {
                let folder = panel.read(cx).folder().map(str::to_owned);
                if let Some(folder) = folder {
                    let absolute = tern_core::paths::join(&folder, path);
                    self.read_for_panel(folder, absolute, Some(*line), cx);
                }
            }
            SearchEvent::Copy(text) => menus::copy_text(text, cx),
        }
    }
}

#[cfg(test)]
mod tests;
