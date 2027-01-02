//! The right panel of what is on screen: each thread has its own, and so
//! does the new thread of each project, as upstream's `rightPanelStore`
//! keeps one per thread. Which there are and which tabs they have, the state knows.
//! What the tabs show is in [`crate::stage::Panels`], and what is not in the state yet of what
//! goes with them is here.

use tern_core::panel::PanelTab;
use tern_core::panel::owners::Owner;
use tern_panel_view::placement::Surface;

use super::*;
use crate::stage::PanelViews;
use crate::state::{
    FileAsked, FileChange, Panel, PanelCame, PanelChange, PanelPrefs, Slot, TabChange,
};

#[cfg(test)]
mod tests;

/// What the preferences say of the panels, for the state.
pub(super) fn prefs_of(prefs: &prefs::Prefs) -> PanelPrefs {
    PanelPrefs {
        hidden: prefs.panel_tools,
        mode: prefs.panels.tools.mode,
    }
}

impl Workspace {
    /// The panel on screen.
    pub(super) fn panel(&self) -> &Panel {
        self.state.panel()
    }

    pub(super) fn change_panels(&mut self, change: PanelChange, cx: &mut Context<Self>) {
        self.take(Input::Panel(change), cx);
    }

    /// Changes the tabs of the panel at `slot`.
    pub(super) fn change_tabs(&mut self, slot: Slot, change: TabChange, cx: &mut Context<Self>) {
        self.change_panels(PanelChange::In(slot, change), cx);
    }

    /// Shows `tab` in the panel at `slot`, which adds it unless the user hid its tool.
    pub(super) fn open_tab(&mut self, slot: Slot, tab: PanelTab, cx: &mut Context<Self>) {
        self.change_tabs(slot, TabChange::Open(tab), cx);
    }

    pub(super) fn has_tab(&self, slot: Slot, tab: &PanelTab) -> bool {
        let panel = self.state.panel_at(slot);
        panel.is_some_and(|panel| panel.tabs().contains(tab))
    }

    /// What the tabs of the panel on screen show.
    pub(super) fn views(&self) -> Option<&PanelViews> {
        self.stage.panels.views(self.panel().slot())
    }

    pub(super) fn views_mut(&mut self) -> &mut PanelViews {
        self.stage.panels.views_mut(self.state.panel().slot())
    }

    /// What the tabs of every panel show, those of the one on screen first.
    pub(super) fn all_views(&self) -> impl Iterator<Item = &PanelViews> {
        self.stage.panels.all(self.panel().slot())
    }

    /// Has the window follow as another panel comes on screen.
    pub(super) fn panel_came(&mut self, came: PanelCame, cx: &mut Context<Self>) {
        let PanelCame { left, mode } = came;
        let left = self.stage.panels.views(left);
        for (_, preview, _) in left.iter().flat_map(|views| &views.previews) {
            // A page off the screen comes off the window.
            preview.update(cx, |preview, cx| preview.set_shown(false, cx));
        }
        prefs::update_panels(|panels| panels.set_mode(Surface::Tools, mode), cx);
        self.stage.panels.add_menu_open = false;
        self.stage.panels.changed = true;
        if let Some(search) = self.search_panel()
            && self.state.searching_panel() != Some(self.panel().slot())
        {
            // Another thread's search took its place on the server.
            search.update(cx, |search, cx| search.ask_again(cx));
        }
    }

    /// Has its size follow the panel that went from the new thread of `project` to
    /// `thread`, which that started as.
    pub(super) fn panel_taken(
        &mut self,
        project: ProjectId,
        thread: ThreadId,
        cx: &mut Context<Self>,
    ) {
        let Some(server) = self.state.servers().active_key() else {
            return;
        };
        if let Some(files) = &mut self.stage.modals.files
            && files.server == *server
            && files.owner == Owner::Draft(project.clone())
        {
            files.owner = Owner::Thread(thread.clone());
        }
        prefs::update_panel_sizes(|sizes| sizes.start(server.origin(), project, thread), cx);
    }

    /// Runs `change` on the slot of `owner`'s panel, on screen or not, for what a
    /// thread asked for and got after the user left it. Nothing runs once the thread
    /// is gone.
    pub(super) fn on_panel_of(
        &mut self,
        owner: Owner,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut Self, Slot, &mut Context<Self>),
    ) {
        if !self.state.can_have_panel(&owner) {
            return;
        }
        self.change_panels(PanelChange::Wanted(owner.clone()), cx);
        if let Some(slot) = self.state.panel_of(&owner).map(Panel::slot) {
            change(self, slot, cx);
        }
    }

    /// The file in `tab` of the panel on screen.
    pub(super) fn file_in_tab(&self, tab: &PanelTab) -> Option<&FilePanel> {
        let file = self.panel().file(tab)?;
        self.views()?.files.get(&file.id())
    }

    pub(super) fn file_in_tab_mut(&mut self, tab: &PanelTab) -> Option<&mut FilePanel> {
        let file = self.panel().file(tab)?.id();
        self.views_mut().files.get_mut(&file)
    }

    /// The files every panel shows.
    pub(super) fn all_open_files(&self) -> impl Iterator<Item = &FilePanel> {
        self.all_views().flat_map(|views| views.files.values())
    }

    /// [`Self::all_open_files`], to change them.
    pub(super) fn all_open_files_mut(&mut self) -> impl Iterator<Item = &mut FilePanel> {
        let views = self.stage.panels.all_mut(self.state.panel().slot());
        views.flat_map(|views| views.files.values_mut())
    }

    /// The thread the shell lists that the thread on screen belongs to,
    /// which a subagent's thread opened from it goes with.
    pub(super) fn listed_parent(&self) -> Option<ThreadId> {
        let opened_from = self.panel().opened_from().cloned();
        opened_from.or_else(|| self.state.selected().cloned())
    }

    /// Asks the server for a file that opens in `owner`'s panel, whichever shows as it
    /// arrives.
    pub(super) fn read_for_panel_of(
        &mut self,
        owner: Owner,
        cwd: String,
        path: String,
        line: Option<u32>,
        cx: &mut Context<Self>,
    ) {
        let file = FileAsked { cwd, path, line };
        self.take(Input::Files(FileChange::Ask { owner, file }), cx);
    }

    /// The same for the panel on screen now.
    pub(super) fn read_for_panel(
        &mut self,
        cwd: String,
        path: String,
        line: Option<u32>,
        cx: &mut Context<Self>,
    ) {
        self.read_for_panel_of(self.state.panel_owner().clone(), cwd, path, line, cx);
    }
}
