//! What the tabs of the panels show, and what the panel itself needs GPUI for. Which
//! panels there are and which tabs each has, [`State::panels`] says.
//!
//! [`State::panels`]: crate::state::State::panels

use std::collections::HashMap;

use gpui_kit::{Entity, FocusHandle, Subscription};
use tern_conversation::file_save::SaveTarget;
use tern_conversation_view::file_panel::FilePanel;
use tern_devices_view::device_list::DeviceList;
use tern_git_view::changes_panel::ChangesPanel;
use tern_git_view::pull_request_panel::PullRequestPanel;
use tern_panel_view::launcher::Launcher;
use tern_panel_view::tabs::TabScroll;
use tern_preview_view::panel::PreviewPanel;
use tern_search_view::search_panel::SearchPanel;
use tokio::sync::oneshot;

use crate::state::Slot;
use crate::workspace::files::FilesTab;
use crate::workspace::preview_agents::AgentsPage;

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

    /// Has a place for the views of each panel of `open`, and drops those of the others.
    pub(in crate::workspace) fn keep(&mut self, open: &[Slot]) {
        self.views.retain(|slot, _| open.contains(slot));
        for slot in open {
            self.views_mut(*slot);
        }
    }
}

/// What the tabs of one panel show, except the Docker engine and the mirrored Mac app
/// window, which are one for the whole window, and the device, which follows the thread
/// from the server.
pub(in crate::workspace) struct PanelViews {
    /// Where the strip of its tabs is scrolled to.
    pub(in crate::workspace) scroll: TabScroll,
    /// The open files, by the path the server read them at.
    pub(in crate::workspace) files: HashMap<String, FilePanel>,
    /// The Files tabs, in the order they opened.
    pub(in crate::workspace) files_tabs: Vec<FilesTab>,
    /// What the thread's runs changed, while its tab is open.
    pub(in crate::workspace) changes: Option<(Entity<ChangesPanel>, Subscription)>,
    /// The thread's pull request, while its tab is open.
    pub(in crate::workspace) pull_request: Option<(Entity<PullRequestPanel>, Subscription)>,
    /// The browser tabs, by the number each took as it opened.
    pub(in crate::workspace) previews: Vec<(u64, Entity<PreviewPanel>, Subscription)>,
    /// The browser tab, or the window of its page, that the thread's agent worked in
    /// last.
    pub(in crate::workspace) agent_preview: Option<AgentsPage>,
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
            files_tabs: Vec::new(),
            changes: None,
            pull_request: None,
            previews: Vec::new(),
            agent_preview: None,
            project_search: None,
            devices: None,
        }
    }

    /// The files it shows, in tabs of their own and in Files tabs.
    pub(in crate::workspace) fn open_files(&self) -> impl Iterator<Item = &FilePanel> {
        let previews = self.files_tabs.iter();
        self.files
            .values()
            .chain(previews.filter_map(|tab| tab.preview.as_ref()))
    }

    pub(in crate::workspace) fn open_files_mut(&mut self) -> impl Iterator<Item = &mut FilePanel> {
        let previews = self.files_tabs.iter_mut();
        self.files
            .values_mut()
            .chain(previews.filter_map(|tab| tab.preview.as_mut()))
    }
}
