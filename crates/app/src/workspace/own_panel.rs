//! The right panel of what is on screen: each thread has its own, and so
//! does the new thread of each project, as upstream's `rightPanelStore`
//! keeps one per thread. Which there are and which tabs they have, the state knows.
//! What the tabs show is in [`stage::Panels`], and what is not in the state yet of what
//! goes with them is here.

use tern_core::panel::owners::Owner;
use tern_core::panel::{PanelTab, ToolTab};
use tern_devices::mini_player::Source;
use tern_panel_view::placement::Surface;

use super::stage::PanelViews;
use super::*;
use crate::state::{DeviceChange, Panel, PanelCame, PanelChange, PanelPrefs, Slot, TabChange};

#[cfg(test)]
mod tests;

/// What the preferences say of the panels, for the state.
pub(super) fn prefs_of(prefs: &prefs::Prefs) -> PanelPrefs {
    PanelPrefs {
        hidden: prefs.panel_tools,
        mode: prefs.panels.tools.mode,
    }
}

/// A file on its way from the server, and whose panel asked for it.
pub(super) struct PanelRead {
    cwd: String,
    path: String,
    line: Option<u32>,
    owner: Owner,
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

    pub(super) fn change_devices(
        &mut self,
        slot: Slot,
        change: DeviceChange,
        cx: &mut Context<Self>,
    ) {
        self.change_tabs(slot, TabChange::Device(change), cx);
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

    /// Has the window follow as another panel comes on screen. The last edits of the open
    /// files are written first.
    pub(super) fn panel_came(&mut self, came: PanelCame, cx: &mut Context<Self>) {
        let PanelCame { left, mode } = came;
        self.flush_files(cx);
        let left = self.stage.panels.views(left);
        for (_, preview, _) in left.iter().flat_map(|views| &views.previews) {
            // A page off the screen comes off the window.
            preview.update(cx, |preview, cx| preview.set_shown(false, cx));
        }
        prefs::update_panels(|panels| panels.set_mode(Surface::Tools, mode), cx);
        self.stage.panels.add_menu_open = false;
        self.stage.panels.changed = true;
        if let Some(search) = self.search_panel()
            && self.content_search.as_ref().map(|sent| sent.panel) != Some(search.entity_id())
        {
            // Another thread's search took its place on the server.
            search.update(cx, |search, cx| search.ask_again(cx));
        }
    }

    /// Has what is kept by whose panel it is follow one that went from the new thread of
    /// `project` to `thread`, which that started as: the files on their way to it and its
    /// size.
    pub(super) fn panel_taken(
        &mut self,
        project: ProjectId,
        thread: ThreadId,
        cx: &mut Context<Self>,
    ) {
        let was = Owner::Draft(project.clone());
        for read in &mut self.panel_reads {
            if read.owner == was {
                read.owner = Owner::Thread(thread.clone());
            }
        }
        if let Some(server) = self.servers().active_key() {
            prefs::update_panel_sizes(|sizes| sizes.start(server.origin(), project, thread), cx);
        }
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

    /// The files every panel shows.
    pub(super) fn all_open_files(&self) -> impl Iterator<Item = &FilePanel> {
        self.all_views().flat_map(PanelViews::open_files)
    }

    /// [`Self::all_open_files`], to change them.
    pub(super) fn all_open_files_mut(&mut self) -> impl Iterator<Item = &mut FilePanel> {
        let views = self.stage.panels.all_mut(self.state.panel().slot());
        views.flat_map(PanelViews::open_files_mut)
    }

    /// The thread the shell lists that the thread on screen belongs to,
    /// which a subagent's thread opened from it goes with.
    pub(super) fn listed_parent(&self) -> Option<ThreadId> {
        let opened_from = self.panel().opened_from().cloned();
        opened_from.or_else(|| self.state.selected().cloned())
    }

    /// Drops the panels of the active server's threads and projects that
    /// are gone.
    pub(super) fn drop_gone_panels(&mut self, cx: &mut Context<Self>) {
        self.change_panels(PanelChange::RowsLeft, cx);
        self.let_go_of_unused(cx);
    }

    /// Lets go of what went with the panels, as the window left the server they were
    /// about. The last edits of their files still go to the server that read them,
    /// with auto save on. With it off, they wait for the user, who was
    /// asked before the server changed.
    pub(super) fn close_panels(&mut self, cx: &mut Context<Self>) {
        // The views went with the panels already. The edits are in `file_saves` alone, so
        // none is lost with them.
        self.flush_files(cx);
        self.panel_reads.clear();
        // No tab shows a file now.
        self.file_saves.forget_all();
        self.let_go_of_unused(cx);
    }

    /// Lets go of what no panel shows any more: the Docker tab's CLI, the
    /// mirrored Mac app window, and a text search still out.
    pub(super) fn let_go_of_unused(&mut self, cx: &mut Context<Self>) {
        let shown = |tab: PanelTab| {
            let mut panels = self.state.panels();
            panels.any(|(_, panel)| panel.tabs().contains(&tab))
        };
        let docker = shown(PanelTab::Tool(ToolTab::Docker));
        let mac_app = shown(PanelTab::MacApp)
            || self.floating.players.floats_anywhere(&Source::MacApp)
            || self.in_window(&Source::MacApp);
        let searching = self.content_search.as_ref().is_none_or(|sent| {
            self.all_views()
                .filter_map(|views| views.project_search.as_ref())
                .any(|(search, _)| search.entity_id() == sent.panel)
        });
        if !docker {
            self.docker = None;
        }
        #[cfg(target_os = "macos")]
        if !mac_app && self.mac_app.take().is_some() {
            // Agents lose the window with the tab.
            self.share_mac_app(None, cx);
        }
        #[cfg(not(target_os = "macos"))]
        let _ = (mac_app, cx);
        if !searching {
            self.cancel_content_search();
        }
    }

    /// Asks the server for a file that opens in `owner`'s panel, whichever shows as it
    /// arrives.
    pub(super) fn read_for_panel_of(
        &mut self,
        owner: Owner,
        cwd: String,
        path: String,
        line: Option<u32>,
    ) {
        let Some(backend) = active_backend(&self.runs, &self.state) else {
            return;
        };
        backend.read_file(cwd.clone(), path.clone(), line);
        self.panel_reads.push(PanelRead {
            cwd,
            path,
            line,
            owner,
        });
    }

    /// The same for the panel on screen now.
    pub(super) fn read_for_panel(&mut self, cwd: String, path: String, line: Option<u32>) {
        self.read_for_panel_of(self.state.panel_owner().clone(), cwd, path, line);
    }

    /// Whose panel asked for a file that arrived.
    pub(super) fn take_reader(&mut self, cwd: &str, path: &str, line: Option<u32>) -> Owner {
        let asked = self
            .panel_reads
            .iter()
            .position(|read| read.cwd == cwd && read.path == path && read.line == line);
        match asked {
            Some(at) => self.panel_reads.remove(at).owner,
            None => self.state.panel_owner().clone(),
        }
    }
}
