//! The right panel of what is on screen: each thread has its own, and so
//! does the new thread of each project, as upstream's `rightPanelStore`
//! keeps one per thread. [`Workspace::panel`] is the one on screen, and
//! [`Workspace::panels`] holds the others as their threads left them.

use std::collections::{HashMap, HashSet};

use tern_core::panel::owners::{Came, Keep, Owner};
use tern_core::panel::{PanelTab, Tabs, ToolTab};
use tern_devices::DeviceKey;
use tern_devices::mini_player::Source;
use tern_panel_view::placement::{PanelMode, Surface};

use super::*;

#[cfg(test)]
mod tests;

/// What one thread's panel holds. What a tab shows goes with it, except the
/// Docker engine and the mirrored Mac app window, which are one for the
/// whole window, and the device, which follows the thread from the server.
#[derive(Default)]
pub(super) struct ThreadPanel {
    pub(super) tabs: Tabs,
    /// Where their strip is scrolled to.
    pub(super) scroll: tern_panel_view::tabs::TabScroll,
    /// Whether it was maximized when the thread left the screen. While it
    /// is on screen the preferences say.
    mode: PanelMode,
    /// The open files, by the path the server read them at.
    pub(super) files: HashMap<String, FilePanel>,
    /// The Files tabs, in the order they opened.
    pub(super) files_tabs: Vec<files::FilesTab>,
    /// What the thread's runs changed, while its tab is open.
    pub(super) changes: Option<(Entity<ChangesPanel>, Subscription)>,
    /// The folder of the stash the Changes tab shows, if it shows one.
    pub(super) stash_folder: Option<String>,
    /// The thread's pull request, while its tab is open.
    pub(super) pull_request: Option<(
        Entity<tern_git_view::pull_request_panel::PullRequestPanel>,
        Subscription,
    )>,
    /// The browser tabs, by the number each took as it opened.
    pub(super) previews: Vec<(
        u64,
        Entity<tern_preview_view::panel::PreviewPanel>,
        Subscription,
    )>,
    /// The browser tab the thread's agent worked in last.
    pub(super) agent_preview: Option<u64>,
    /// The search of the thread's files, while its tab is open.
    pub(super) project_search: Option<(Entity<SearchPanel>, Subscription)>,
    /// The server's devices, while the device tab shows them.
    pub(super) devices: Option<(
        Entity<tern_devices_view::device_list::DeviceList>,
        Subscription,
    )>,
    /// The device its tab shows, or none for the list.
    pub(super) device_shown: Option<DeviceKey>,
    /// The device its tab stays for while it floats, since the panel was put
    /// away with it.
    pub(super) device_kept: Option<DeviceKey>,
    /// The device the user last asked to see in the tab.
    pub(super) device_wanted: Option<DeviceKey>,
    /// For a subagent's thread the shell does not list, the listed thread
    /// it was opened from, which it goes with.
    pub(super) opened_from: Option<ThreadId>,
}

impl Keep for ThreadPanel {
    fn holds_anything(&self) -> bool {
        !self.tabs.is_empty()
            || self.tabs.is_shown()
            || self.device_wanted.is_some()
            || self.opened_from.is_some()
    }
}

impl ThreadPanel {
    /// The files it shows, in tabs of their own and in Files tabs.
    pub(super) fn open_files(&self) -> impl Iterator<Item = &FilePanel> {
        self.files.values().chain(
            self.files_tabs
                .iter()
                .filter_map(|tab| tab.preview.as_ref()),
        )
    }

    pub(super) fn open_files_mut(&mut self) -> impl Iterator<Item = &mut FilePanel> {
        self.files.values_mut().chain(
            self.files_tabs
                .iter_mut()
                .filter_map(|tab| tab.preview.as_mut()),
        )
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
    /// Brings the panel of what is on screen now in place of the one that
    /// was, which is put away as it is. The last edits of its files are
    /// written first.
    pub(super) fn show_own_panel(&mut self, cx: &mut Context<Self>) {
        let owner = match (&self.draft, &self.selected) {
            (Some(project), _) => Owner::Draft(project.clone()),
            (None, Some(thread)) => Owner::Thread(thread.clone()),
            (None, None) => Owner::Nothing,
        };
        if *self.panels.on_screen() == owner {
            return;
        }
        self.flush_files(cx);
        let open = self.panel.tabs.is_shown();
        self.panel.mode = prefs::get(cx).panels.tools.mode;
        for (_, preview, _) in &self.panel.previews {
            // A page off the screen comes off the window.
            preview.update(cx, |preview, cx| preview.set_shown(false, cx));
        }
        let came = self.bring_panel(owner.clone(), cx);
        if came == Came::New && open && self.panel_on_launch.is_some() {
            // The panel left open at the last quit opens on the first
            // thread on screen.
            self.panel.tabs.toggle_collapsed();
            self.panel.mode = self.panel_on_launch.unwrap_or_default();
        }
        if owner != Owner::Nothing && self.panel_on_launch.take().is_some() {
            // The thread took the panel of the empty screen along.
            self.panels.retain(|owner, _| *owner != Owner::Nothing);
        }
        let mode = match (self.panel.tabs.is_shown(), self.panel.mode) {
            (false, _) => PanelMode::Collapsed,
            (true, PanelMode::Collapsed) => PanelMode::Expanded,
            (true, mode) => mode,
        };
        prefs::update_panels(|panels| panels.set_mode(Surface::Tools, mode), cx);
        self.add_menu_open = false;
        self.panel_changed = true;
        if let Some((search, _)) = &self.panel.project_search
            && self.content_search.as_ref().map(|sent| sent.panel) != Some(search.entity_id())
        {
            // Another thread's search took its place on the server.
            search.update(cx, |search, cx| search.ask_again(cx));
        }
    }

    /// Brings `owner`'s panel in place of the one on screen. A thread that a
    /// new thread started as takes along the panel of that one, with the files
    /// on their way to it and its size.
    fn bring_panel(&mut self, owner: Owner, cx: &mut Context<Self>) -> Came {
        let came = self.panels.show(owner.clone(), &mut self.panel);
        if let (Came::Started(project), Owner::Thread(thread)) = (&came, &owner) {
            let was = Owner::Draft(project.clone());
            for read in &mut self.panel_reads {
                if read.owner == was {
                    read.owner = owner.clone();
                }
            }
            if let Some(server) = self.servers.active_key() {
                let (project, thread) = (project.clone(), thread.clone());
                prefs::update_panel_sizes(
                    |sizes| sizes.start(server.origin(), project, thread),
                    cx,
                );
            }
        }
        came
    }

    /// Runs `change` with `owner`'s panel in place of the one on screen,
    /// for what a thread asked for and got after the user left it. Nothing
    /// runs once the thread is gone.
    pub(super) fn on_panel_of(
        &mut self,
        owner: Owner,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut Self, &mut Context<Self>),
    ) {
        let here = self.panels.on_screen().clone();
        if owner == here {
            change(self, cx);
        } else if self.still_there(&owner) {
            self.bring_panel(owner, cx);
            change(self, cx);
            self.bring_panel(here, cx);
        }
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

    /// Every panel: the one on screen, then those put away.
    pub(super) fn all_panels(&self) -> impl Iterator<Item = &ThreadPanel> {
        std::iter::once(&self.panel).chain(self.panels.away())
    }

    /// The files every panel shows.
    pub(super) fn all_open_files(&self) -> impl Iterator<Item = &FilePanel> {
        self.all_panels().flat_map(ThreadPanel::open_files)
    }

    /// [`Self::all_open_files`], to change them.
    pub(super) fn all_open_files_mut(&mut self) -> impl Iterator<Item = &mut FilePanel> {
        std::iter::once(&mut self.panel)
            .chain(self.panels.away_mut())
            .flat_map(ThreadPanel::open_files_mut)
    }

    /// The thread the shell lists that the thread on screen belongs to,
    /// which a subagent's thread opened from it goes with.
    pub(super) fn listed_parent(&self) -> Option<ThreadId> {
        self.panel
            .opened_from
            .clone()
            .or_else(|| self.selected.clone())
    }

    /// Drops the panels of the active server's threads and projects that
    /// are gone.
    pub(super) fn drop_gone_panels(&mut self, cx: &mut Context<Self>) {
        let shell = active_shell(&self.servers);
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
        self.let_go_of_unused(cx);
    }

    /// Closes every panel, as the window leaves the server they are about.
    /// The last edits of their files still go to the server that read them,
    /// with auto save on. With it off, they wait for the user, who was
    /// asked before the server changed.
    pub(super) fn close_panels(&mut self, cx: &mut Context<Self>) {
        self.flush_files(cx);
        let open = self.panel.tabs.is_shown();
        self.panels.clear();
        self.panel = ThreadPanel::default();
        self.panel_reads.clear();
        // No tab shows a file now.
        self.file_saves.forget_all();
        if open && self.panel_on_launch.is_some() {
            // No thread showed yet.
            self.panel.tabs.toggle_collapsed();
        }
        self.let_go_of_unused(cx);
    }

    /// Lets go of what no panel shows any more: the Docker tab's CLI, the
    /// mirrored Mac app window, and a text search still out.
    pub(super) fn let_go_of_unused(&mut self, cx: &mut Context<Self>) {
        let shown = |tab: PanelTab| self.all_panels().any(|panel| panel.tabs.contains(&tab));
        let docker = shown(PanelTab::Tool(ToolTab::Docker));
        let mac_app = shown(PanelTab::MacApp)
            || self.floating.players.floats_anywhere(&Source::MacApp)
            || self.in_window(&Source::MacApp);
        let searching = self.content_search.as_ref().is_none_or(|sent| {
            self.all_panels()
                .filter_map(|panel| panel.project_search.as_ref())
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

    /// Asks the server for a file that opens in the panel on screen now,
    /// whichever shows as it arrives.
    pub(super) fn read_for_panel(&mut self, cwd: String, path: String, line: Option<u32>) {
        let Some(backend) = active_backend(&self.servers) else {
            return;
        };
        backend.read_file(cwd.clone(), path.clone(), line);
        self.panel_reads.push(PanelRead {
            cwd,
            path,
            line,
            owner: self.panels.on_screen().clone(),
        });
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
