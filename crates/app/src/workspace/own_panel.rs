//! The right panel of what is on screen: each thread has its own, and so
//! does the new thread of each project, as upstream's `rightPanelStore`
//! keeps one per thread. [`Workspace::panels`] holds them all, the one on
//! screen among them, and [`stage::Panels`] what their tabs show.

use std::collections::HashSet;

use tern_core::panel::owners::{Came, Keep, Owner, Panels};
use tern_core::panel::{PanelTab, Tabs, ToolTab};
use tern_devices::device_tabs::DeviceTabs;
use tern_devices::mini_player::Source;
use tern_panel_view::placement::{PanelMode, Surface};

use super::stage::PanelViews;
use super::*;
use crate::state::Slot;

#[cfg(test)]
mod tests;

/// One thread's panel. What its tabs show is in the [`PanelViews`] of its slot.
pub(super) struct Panel {
    pub(super) slot: Slot,
    pub(super) tabs: Tabs,
    /// Whether it was maximized when the thread left the screen. While it
    /// is on screen the preferences say.
    mode: PanelMode,
    /// The folder of the stash the Changes tab shows, if it shows one.
    pub(super) stash_folder: Option<String>,
    /// What it knows of the devices with tabs of their own.
    pub(super) device_tabs: DeviceTabs,
    /// For a subagent's thread the shell does not list, the listed thread
    /// it was opened from, which it goes with.
    pub(super) opened_from: Option<ThreadId>,
}

impl Keep for Panel {
    fn new() -> Self {
        Self {
            slot: Slot::fresh(),
            tabs: Tabs::default(),
            mode: PanelMode::default(),
            stash_folder: None,
            device_tabs: DeviceTabs::default(),
            opened_from: None,
        }
    }

    fn holds_anything(&self) -> bool {
        !self.tabs.is_empty()
            || self.tabs.is_shown()
            || self.device_tabs.holds_anything()
            || self.opened_from.is_some()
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
        self.panels.shown()
    }

    pub(super) fn panel_mut(&mut self) -> &mut Panel {
        self.panels.shown_mut()
    }

    /// The panel at `slot`, on screen or not, while there is one.
    pub(super) fn panel_at(&self, slot: Slot) -> Option<&Panel> {
        let mut panels = self.panels.iter().map(|(_, panel)| panel);
        panels.find(|panel| panel.slot == slot)
    }

    pub(super) fn panel_at_mut(&mut self, slot: Slot) -> Option<&mut Panel> {
        let mut panels = self.panels.iter_mut().map(|(_, panel)| panel);
        panels.find(|panel| panel.slot == slot)
    }

    /// Shows `tab` in the panel at `slot`, which adds it unless the user hid its tool.
    /// Says whether it is new there.
    pub(super) fn open_tab(&mut self, slot: Slot, tab: PanelTab, cx: &App) -> bool {
        let hidden = &prefs::get(cx).panel_tools;
        let panel = self.panel_at_mut(slot);
        panel.is_some_and(|panel| panel.tabs.open(tab, hidden))
    }

    pub(super) fn has_tab(&self, slot: Slot, tab: &PanelTab) -> bool {
        let panel = self.panel_at(slot);
        panel.is_some_and(|panel| panel.tabs.contains(tab))
    }

    /// What the tabs of the panel on screen show.
    pub(super) fn views(&self) -> Option<&PanelViews> {
        self.stage.panels.views(self.panel().slot)
    }

    pub(super) fn views_mut(&mut self) -> &mut PanelViews {
        self.stage.panels.views_mut(self.panels.shown().slot)
    }

    /// Has the views go by the panels there are.
    pub(super) fn keep_panel_views(&mut self) {
        let open: Vec<Slot> = self.panels.iter().map(|(_, panel)| panel.slot).collect();
        self.stage.panels.keep(&open);
    }

    /// Brings the panel of what is on screen now in place of the one that
    /// was, which is put away as it is. The last edits of its files are
    /// written first.
    pub(super) fn show_own_panel(&mut self, cx: &mut Context<Self>) {
        let owner = match (self.state.draft(), self.state.selected()) {
            (Some(project), _) => Owner::Draft(project.clone()),
            (None, Some(thread)) => Owner::Thread(thread.clone()),
            (None, None) => Owner::Nothing,
        };
        if *self.panels.on_screen() == owner {
            return;
        }
        self.flush_files(cx);
        let open = self.panel().tabs.is_shown();
        self.panel_mut().mode = prefs::get(cx).panels.tools.mode;
        for (_, preview, _) in self.views().iter().flat_map(|views| &views.previews) {
            // A page off the screen comes off the window.
            preview.update(cx, |preview, cx| preview.set_shown(false, cx));
        }
        let came = self.panels.show(owner.clone());
        self.started_panel(&came, &owner, cx);
        if came == Came::New && open && self.panel_on_launch.is_some() {
            // The panel left open at the last quit opens on the first
            // thread on screen.
            let mode = self.panel_on_launch.unwrap_or_default();
            let panel = self.panel_mut();
            panel.tabs.toggle_collapsed();
            panel.mode = mode;
        }
        if owner != Owner::Nothing && self.panel_on_launch.take().is_some() {
            // The thread took the panel of the empty screen along.
            self.panels.retain(|owner, _| *owner != Owner::Nothing);
        }
        self.keep_panel_views();
        let panel = self.panel();
        let mode = match (panel.tabs.is_shown(), panel.mode) {
            (false, _) => PanelMode::Collapsed,
            (true, PanelMode::Collapsed) => PanelMode::Expanded,
            (true, mode) => mode,
        };
        prefs::update_panels(|panels| panels.set_mode(Surface::Tools, mode), cx);
        self.stage.panels.add_menu_open = false;
        self.stage.panels.changed = true;
        if let Some((search, _)) = self.views().and_then(|views| views.project_search.as_ref())
            && self.content_search.as_ref().map(|sent| sent.panel) != Some(search.entity_id())
        {
            // Another thread's search took its place on the server.
            search.update(cx, |search, cx| search.ask_again(cx));
        }
    }

    /// Has what is kept by whose panel it is follow one that `came` to `owner` from the
    /// new thread that this one started as: the files on their way to it and its size.
    fn started_panel(&mut self, came: &Came, owner: &Owner, cx: &mut Context<Self>) {
        let (Came::Started(project), Owner::Thread(thread)) = (came, owner) else {
            return;
        };
        let was = Owner::Draft(project.clone());
        for read in &mut self.panel_reads {
            if read.owner == was {
                read.owner = owner.clone();
            }
        }
        if let Some(server) = self.servers().active_key() {
            let (project, thread) = (project.clone(), thread.clone());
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
        if owner != *self.panels.on_screen() && !self.still_there(&owner) {
            return;
        }
        let came = self.panels.make(&owner);
        self.started_panel(&came, &owner, cx);
        if let Some(slot) = self.panels.of(&owner).map(|panel| panel.slot) {
            change(self, slot, cx);
        }
        // Unless something came to it, there is no panel to keep.
        self.panels.drop_empty();
        self.keep_panel_views();
    }

    /// Whether the thread or project of a panel is still on the server.
    fn still_there(&self, owner: &Owner) -> bool {
        let shell = self.shell();
        match owner {
            Owner::Nothing => true,
            Owner::Thread(thread) => shell.threads.iter().any(|row| row.id == *thread),
            Owner::Draft(project) => shell.projects.iter().any(|row| row.id == *project),
        }
    }

    /// What the tabs of every panel show, those of the one on screen first.
    pub(super) fn all_views(&self) -> impl Iterator<Item = &PanelViews> {
        self.stage.panels.all(self.panel().slot)
    }

    /// The files every panel shows.
    pub(super) fn all_open_files(&self) -> impl Iterator<Item = &FilePanel> {
        self.all_views().flat_map(PanelViews::open_files)
    }

    /// [`Self::all_open_files`], to change them.
    pub(super) fn all_open_files_mut(&mut self) -> impl Iterator<Item = &mut FilePanel> {
        let views = self.stage.panels.all_mut(self.panels.shown().slot);
        views.flat_map(PanelViews::open_files_mut)
    }

    /// The thread the shell lists that the thread on screen belongs to,
    /// which a subagent's thread opened from it goes with.
    pub(super) fn listed_parent(&self) -> Option<ThreadId> {
        let opened_from = self.panel().opened_from.clone();
        opened_from.or_else(|| self.state.selected().cloned())
    }

    /// Drops the panels of the active server's threads and projects that
    /// are gone.
    pub(super) fn drop_gone_panels(&mut self, cx: &mut Context<Self>) {
        let shell = active_shell(&self.state);
        // Until the shell is whole, a thread it does not list yet may still
        // be there.
        if !shell.synchronized {
            return;
        }
        let threads: HashSet<&ThreadId> = shell.threads.iter().map(|row| &row.id).collect();
        let projects: HashSet<&ProjectId> = shell.projects.iter().map(|row| &row.id).collect();
        self.panels.retain(|owner, panel| match owner {
            Owner::Nothing => true,
            Owner::Thread(thread) => {
                threads.contains(thread)
                    || panel
                        .opened_from
                        .as_ref()
                        .is_some_and(|parent| threads.contains(parent))
            }
            Owner::Draft(project) => projects.contains(project),
        });
        self.keep_panel_views();
        self.let_go_of_unused(cx);
    }

    /// Closes every panel, as the window leaves the server they are about.
    /// The last edits of their files still go to the server that read them,
    /// with auto save on. With it off, they wait for the user, who was
    /// asked before the server changed.
    pub(super) fn close_panels(&mut self, cx: &mut Context<Self>) {
        self.flush_files(cx);
        let open = self.panel().tabs.is_shown();
        self.panels = Panels::new();
        self.keep_panel_views();
        self.panel_reads.clear();
        // No tab shows a file now.
        self.file_saves.forget_all();
        if open && self.panel_on_launch.is_some() {
            // No thread showed yet.
            self.panel_mut().tabs.toggle_collapsed();
        }
        self.let_go_of_unused(cx);
    }

    /// Lets go of what no panel shows any more: the Docker tab's CLI, the
    /// mirrored Mac app window, and a text search still out.
    pub(super) fn let_go_of_unused(&mut self, cx: &mut Context<Self>) {
        let shown = |tab: PanelTab| {
            let mut panels = self.panels.iter();
            panels.any(|(_, panel)| panel.tabs.contains(&tab))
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
        self.read_for_panel_of(self.panels.on_screen().clone(), cwd, path, line);
    }

    /// Whose panel asked for a file that arrived.
    pub(super) fn take_reader(&mut self, cwd: &str, path: &str, line: Option<u32>) -> Owner {
        let asked = self
            .panel_reads
            .iter()
            .position(|read| read.cwd == cwd && read.path == path && read.line == line);
        match asked {
            Some(at) => self.panel_reads.remove(at).owner,
            None => self.panels.on_screen().clone(),
        }
    }
}
