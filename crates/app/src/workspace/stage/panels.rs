//! What the tabs of the panels show, and what the panel itself needs GPUI for. Which
//! panels there are and which tabs each has, [`State::panels`] says.
//!
//! [`State::panels`]: crate::state::State::panels

use std::collections::HashMap;

use gpui_kit::{Entity, FocusHandle, Subscription};
use tern_conversation::file_save::SaveTarget;
use tern_conversation_view::file_panel::FilePanel;
use tern_core::Unique;
use tern_devices_view::device_list::DeviceList;
use tern_docker_view::docker_panel::DockerPanel;
use tern_git_view::changes_panel::ChangesPanel;
use tern_git_view::pull_request_panel::PullRequestPanel;
use tern_panel_view::launcher::Launcher;
use tern_panel_view::tabs::TabScroll;
use tern_preview_view::panel::PreviewPanel;
use tern_search_view::search_panel::SearchPanel;
use tokio::sync::oneshot;

use crate::state::{DockerId, FileId, OpenPanel, Slot};
use crate::workspace::files::Tree;

pub(in crate::workspace) struct Panels {
    views: HashMap<Slot, PanelViews>,
    /// What the panel shows with no tab open, to pick what to open.
    pub(in crate::workspace) launcher: Entity<Launcher>,
    /// The menu of the "+" after the panel's tabs, and whether it is open.
    pub(in crate::workspace) add_menu: Entity<Launcher>,
    pub(in crate::workspace) add_menu_open: bool,
    pub(in crate::workspace) _launcher_events: [Subscription; 2],
    /// Holds focus in the panel when nothing in its tab does, so the panel's
    /// shortcuts, such as closing its tab, still reach it.
    pub(in crate::workspace) focus: FocusHandle,
    /// Holds focus after a press on a file the panel shows, so Cmd-F finds in it.
    pub(in crate::workspace) file_focus: FocusHandle,
    /// Set as another panel comes on screen, so focus the old one held goes to the
    /// workspace.
    pub(in crate::workspace) changed: bool,
    /// What draws the containers of this computer, one for all panels, while one of them has
    /// the Docker tab.
    pub(in crate::workspace) docker: Option<(DockerId, Entity<DockerPanel>)>,
    /// Whether the edge of the Files tab's tree is being dragged.
    pub(in crate::workspace) files_pane_dragged: bool,
    /// Who waits for the write of a file that is under way, before it is read again. They
    /// are dropped as it ends, which tells them.
    awaited_writes: HashMap<SaveTarget, Vec<oneshot::Sender<()>>>,
}

impl Panels {
    pub(in crate::workspace) fn new(
        launcher: Entity<Launcher>,
        add_menu: Entity<Launcher>,
        launcher_events: [Subscription; 2],
        focus: FocusHandle,
        file_focus: FocusHandle,
    ) -> Self {
        Self {
            views: HashMap::new(),
            launcher,
            add_menu,
            add_menu_open: false,
            _launcher_events: launcher_events,
            focus,
            file_focus,
            changed: false,
            docker: None,
            files_pane_dragged: false,
            awaited_writes: HashMap::new(),
        }
    }

    /// What ends with the write of the file at `target`, which is under way.
    pub(in crate::workspace) fn await_write(
        &mut self,
        target: &SaveTarget,
    ) -> oneshot::Receiver<()> {
        let (ends, ended) = oneshot::channel();
        let waiting = self.awaited_writes.entry(target.clone());
        waiting.or_default().push(ends);
        ended
    }

    pub(in crate::workspace) fn write_ended(&mut self, target: &SaveTarget) {
        self.awaited_writes.remove(target);
    }

    /// The views of the panel at `slot`, while there is that panel.
    pub(in crate::workspace) fn views(&self, slot: Slot) -> Option<&PanelViews> {
        self.views.get(&slot)
    }

    /// The same, to change them.
    pub(in crate::workspace) fn views_mut(&mut self, slot: Slot) -> &mut PanelViews {
        self.views.entry(slot).or_insert_with(PanelViews::new)
    }

    /// Those of every panel, with those of `first` before the others.
    pub(in crate::workspace) fn all(&self, first: Slot) -> impl Iterator<Item = &PanelViews> {
        let others = self.views.iter().filter(move |(slot, _)| **slot != first);
        let first = self.views.get(&first);
        first.into_iter().chain(others.map(|(_, views)| views))
    }

    pub(in crate::workspace) fn all_mut(
        &mut self,
        first: Slot,
    ) -> impl Iterator<Item = &mut PanelViews> {
        let mut views: Vec<_> = self.views.iter_mut().collect();
        views.sort_by_key(|(slot, _)| **slot != first);
        views.into_iter().map(|(_, views)| views)
    }

    /// Those of every panel but the one at `slot`.
    pub(in crate::workspace) fn others_mut(
        &mut self,
        slot: Slot,
    ) -> impl Iterator<Item = &mut PanelViews> {
        let others = self.views.iter_mut().filter(move |(of, _)| **of != slot);
        others.map(|(_, views)| views)
    }

    /// Has a place for the views of each panel of `open`, and drops those of the others and
    /// of the files, trees, browser tabs and lists of devices that are not there.
    pub(in crate::workspace) fn keep(&mut self, open: &[OpenPanel]) {
        self.views
            .retain(|slot, _| open.iter().any(|panel| panel.slot == *slot));
        for OpenPanel {
            slot,
            files,
            trees,
            browsers,
            device_list,
        } in open
        {
            let views = self.views_mut(*slot);
            views.files.retain(|file, _| files.contains(file));
            views.trees.retain(|tree| trees.contains(&tree.id));
            views.previews.retain(|(tab, ..)| browsers.contains(tab));
            views.devices.take_if(|_| !device_list);
        }
    }
}

/// What the tabs of one panel show, except the Docker engine ([`Panels::docker`]) and the
/// mirrored Mac app window, which are one for the whole window, and the device, which
/// follows the thread from the server.
pub(in crate::workspace) struct PanelViews {
    /// Where the strip of its tabs is scrolled to.
    pub(in crate::workspace) scroll: TabScroll,
    /// The open files, in tabs of their own and in Files tabs.
    pub(in crate::workspace) files: HashMap<FileId, FilePanel>,
    /// The trees of the Files tabs.
    pub(in crate::workspace) trees: Vec<Tree>,
    /// What the thread's runs changed, while its tab is open.
    pub(in crate::workspace) changes: Option<(Entity<ChangesPanel>, Subscription)>,
    /// The thread's pull request, while its tab is open.
    pub(in crate::workspace) pull_request: Option<(Entity<PullRequestPanel>, Subscription)>,
    /// The browser tabs, by the number each took as it opened, in that order.
    pub(in crate::workspace) previews: Vec<(Unique, Entity<PreviewPanel>, Subscription)>,
    /// The search of the thread's files, while its tab is open.
    pub(in crate::workspace) project_search: Option<(Entity<SearchPanel>, Subscription)>,
    /// The server's devices to pick one from, while the tab of that list is open.
    pub(in crate::workspace) devices: Option<(Entity<DeviceList>, Subscription)>,
}

impl PanelViews {
    fn new() -> Self {
        Self {
            scroll: TabScroll::default(),
            files: HashMap::new(),
            trees: Vec::new(),
            changes: None,
            pull_request: None,
            previews: Vec::new(),
            project_search: None,
            devices: None,
        }
    }
}
