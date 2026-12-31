//! The Search tab: the text of the files in the folder of the thread on
//! screen, searched by its server, so a server on another machine searches
//! its own files.

use tern_core::RpcError;
use tern_core::panel::{PanelTab, ToolTab};
use tern_protocol::project::SearchContentsResult;

use super::*;
use crate::state::Slot;

/// The text search the server runs, one at a time.
pub(super) struct Sent {
    /// Its number, over the searches of every thread's panel.
    number: u64,
    /// The Search tab that asked, and its own number for the search.
    pub(super) panel: EntityId,
    ticket: u64,
}
use tern_search_view::search_panel::{SearchEvent, SearchPanel};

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
            let events = cx.subscribe(&panel, |this, panel, event, cx| {
                this.search_event(&panel, event, cx)
            });
            *search = Some((panel, events));
        }
        self.open_tab(slot, tab.clone(), cx);
        if !self.has_tab(slot, &tab) {
            // The user hid the tool.
            self.drop_project_search(slot);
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

    /// Lets go of the Search tab of the panel at `slot`, stopping any search still out.
    pub(super) fn drop_project_search(&mut self, slot: Slot) {
        let search = self.stage.panels.views_mut(slot).project_search.take();
        if let Some((panel, _)) = search
            && self.searches_for(&panel)
        {
            self.cancel_content_search();
        }
    }

    /// Whether the search the server runs is `panel`'s.
    fn searches_for(&self, panel: &Entity<SearchPanel>) -> bool {
        self.content_search
            .as_ref()
            .is_some_and(|sent| sent.panel == panel.entity_id())
    }

    /// Stops the text search the server runs, if any.
    pub(super) fn cancel_content_search(&mut self) {
        if self.content_search.take().is_some()
            && let Some(backend) = self.backend()
        {
            backend.cancel_content_search();
        }
    }

    /// Hands the answer to the search with `number` to the tab that asked,
    /// on screen or not.
    pub(super) fn contents_found(
        &mut self,
        number: u64,
        result: Result<SearchContentsResult, RpcError>,
        cx: &mut Context<Self>,
    ) {
        let Some(sent) = self.content_search.take_if(|sent| sent.number == number) else {
            return;
        };
        let asked = self
            .all_views()
            .filter_map(|views| views.project_search.as_ref())
            .find(|(panel, _)| panel.entity_id() == sent.panel)
            .map(|(panel, _)| panel.clone());
        if let Some(panel) = asked {
            panel.update(cx, |panel, cx| panel.receive(sent.ticket, result, cx));
        }
    }

    fn search_event(
        &mut self,
        panel: &Entity<SearchPanel>,
        event: &SearchEvent,
        cx: &mut Context<Self>,
    ) {
        match event {
            SearchEvent::Search(ticket, input) => {
                self.content_searches += 1;
                let number = self.content_searches;
                if let Some(backend) = self.backend() {
                    backend.search_contents(number, input.clone());
                    self.content_search = Some(Sent {
                        number,
                        panel: panel.entity_id(),
                        ticket: ticket.0,
                    });
                }
            }
            SearchEvent::Cancel => {
                if self.searches_for(panel) {
                    self.cancel_content_search();
                }
            }
            SearchEvent::Open(path, line) => {
                let folder = panel.read(cx).folder().map(str::to_owned);
                if let Some(folder) = folder {
                    let absolute = tern_core::paths::join(&folder, path);
                    self.read_for_panel(folder, absolute, Some(*line));
                }
            }
            SearchEvent::Copy(text) => menus::copy_text(text, cx),
        }
    }
}

#[cfg(test)]
mod tests;
