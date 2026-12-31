//! The Files tabs: the tree of the folder of the thread on screen, listed by
//! its server, so a server on another machine lists its own files. A file
//! opened from one opens as a link to it does, and text shows in the tab
//! itself, so several tabs keep several files open.

use tern_conversation::file_links::FileLink;
use tern_conversation_view::file_panel::FilePanel;
use tern_core::RpcError;
use tern_core::panel::PanelTab;
use tern_core::paths;
use tern_explorer_view::files_tab::{self, ShownFile};
use tern_explorer_view::panel::{FilesEvent, FilesPanel};
use tern_protocol::project::{
    LIST_ENTRIES, ListEntriesResult, ROOT_NOT_FOUND, SEARCH_ENTRIES, SearchEntriesResult,
};

use super::*;
use crate::state::{Slot, TabChange};

pub(super) use tern_explorer_view::files_tab::FilesPaneResize;

/// One Files tab.
pub(super) struct FilesTab {
    /// The number it took as it opened, which its [`PanelTab::Files`] names.
    pub(super) id: u64,
    pub(super) panel: Entity<FilesPanel>,
    /// The file it shows beside its tree.
    pub(super) preview: Option<FilePanel>,
    /// The file it asked to open, by its path on the server and from the
    /// folder, until it is read.
    pub(super) pending: Option<(String, String)>,
    _events: Subscription,
}

impl Workspace {
    /// Shows a Files tab with the keys on its rows. One that shows only its
    /// tree comes forward; while every one shows a file, a new one opens, to
    /// pick another file in.
    pub(super) fn open_files_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.place_files_tab(self.panel().slot(), window, cx) else {
            return;
        };
        self.sync_files_tabs(cx);
        if let Some(tab) = self.files_tab(id) {
            let focus = tab.panel.focus_handle(cx);
            window.focus(&focus, cx);
        }
        cx.notify();
    }

    /// Puts the Files tab [`Self::open_files_tab`] shows in the panel at `slot`, for
    /// [`Self::sync_files_tabs`] to tell it its folder, and returns its
    /// number. None when the user hid the tool.
    pub(super) fn place_files_tab(
        &mut self,
        slot: Slot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<u64> {
        let bare = |tab: &&FilesTab| tab.preview.is_none();
        let id = match self.files_tabs(slot).iter().find(bare) {
            Some(tab) => tab.id,
            None => self.add_files_tab(slot, window, cx),
        };
        let tab = PanelTab::Files(id);
        self.open_tab(slot, tab.clone(), cx);
        if !self.has_tab(slot, &tab) {
            // The user hid the tool.
            self.drop_files_tab(slot, id, cx);
            return None;
        }
        Some(id)
    }

    /// Makes a Files tab for the panel at `slot`, not in the strip yet, and returns its
    /// number.
    fn add_files_tab(&mut self, slot: Slot, window: &mut Window, cx: &mut Context<Self>) -> u64 {
        self.next_files += 1;
        let id = self.next_files;
        let kept = prefs::get(cx).files;
        let panel = cx.new(|cx| {
            let mut panel = FilesPanel::new(window, cx);
            panel.restore(kept);
            panel
        });
        let events = cx.subscribe_in(&panel, window, move |this, _, event, window, cx| {
            this.files_event(id, event, window, cx)
        });
        self.files_tabs_mut(slot).push(FilesTab {
            id,
            panel,
            preview: None,
            pending: None,
            _events: events,
        });
        id
    }

    /// The Files tabs of the panel at `slot`.
    fn files_tabs(&self, slot: Slot) -> &[FilesTab] {
        let views = self.stage.panels.views(slot);
        views.map_or(&[], |views| views.files_tabs.as_slice())
    }

    fn files_tabs_mut(&mut self, slot: Slot) -> &mut Vec<FilesTab> {
        &mut self.stage.panels.views_mut(slot).files_tabs
    }

    /// The Files tab of the panel on screen that took the number `id`.
    pub(super) fn files_tab(&self, id: u64) -> Option<&FilesTab> {
        let mut tabs = self.files_tabs(self.panel().slot()).iter();
        tabs.find(|tab| tab.id == id)
    }

    fn files_tab_mut(&mut self, id: u64) -> Option<&mut FilesTab> {
        let mut tabs = self.views_mut().files_tabs.iter_mut();
        tabs.find(|tab| tab.id == id)
    }

    /// The tree of the Files tab that took the number `id`, in any thread's
    /// panel: what it asked for can arrive after the user left its thread.
    fn files_panel(&self, id: u64) -> Option<Entity<FilesPanel>> {
        self.all_views()
            .flat_map(|views| &views.files_tabs)
            .find(|tab| tab.id == id)
            .map(|tab| tab.panel.clone())
    }

    /// The Files tab that shows.
    fn active_files_tab(&self) -> Option<&FilesTab> {
        match self.panel().tabs().active()? {
            PanelTab::Files(id) => self.files_tab(*id),
            _ => None,
        }
    }

    /// The Files tab of the panel at `slot` that asked to open the file at `path` on the
    /// server.
    pub(super) fn files_tab_awaiting(&self, slot: Slot, path: &str) -> Option<u64> {
        self.files_tabs(slot)
            .iter()
            .find(|tab| tab.pending.as_ref().is_some_and(|(file, _)| file == path))
            .map(|tab| tab.id)
    }

    /// Lets go of a Files tab of the panel at `slot`. The last edits of its file are
    /// written.
    pub(super) fn drop_files_tab(&mut self, slot: Slot, id: u64, cx: &mut Context<Self>) {
        let tabs = self.files_tabs_mut(slot);
        if let Some(index) = tabs.iter().position(|tab| tab.id == id) {
            let tab = tabs.remove(index);
            if let Some(file) = tab.preview {
                self.leave_file(file.save_target(), cx);
            }
        }
    }

    /// Tells the Files tabs which folder to show: the thread's worktree or
    /// project folder, or the project a new thread starts in.
    pub(super) fn sync_files_tabs(&mut self, cx: &mut Context<Self>) {
        let slot = self.panel().slot();
        if self.files_tabs(slot).is_empty() {
            return;
        }
        let folder = self
            .thread_folder()
            .or_else(|| self.state.draft_root().map(str::to_owned));
        let name = self.files_root_name(folder.as_deref());
        let here = self.on_this_mac();
        let change = self.stage.conversations.main.read(cx).folder_change_key();
        let mut left = Vec::new();
        for tab in self.files_tabs_mut(slot) {
            let previewing = tab.panel.update(cx, |panel, cx| {
                panel.set_folder(folder.clone(), here, cx);
                panel.set_browser(tern_preview_view::host::SUPPORTED);
                panel.set_root_name(name.clone());
                panel.set_mutation(change.clone(), cx);
                panel.previewing()
            });
            if !previewing && let Some(file) = tab.preview.take() {
                left.push(file);
            }
        }
        if left.is_empty() {
            return;
        }
        for file in left {
            self.leave_file(file.save_target(), cx);
        }
        self.close_spare_files_tabs(cx);
    }

    /// Keeps one of the Files tabs that show only a tree, the one on screen
    /// if it is one. The folder changed under their files, so they are all
    /// the same tree now.
    fn close_spare_files_tabs(&mut self, cx: &mut Context<Self>) {
        let slot = self.panel().slot();
        let bare: Vec<u64> = self
            .files_tabs(slot)
            .iter()
            .filter(|tab| tab.preview.is_none())
            .map(|tab| tab.id)
            .collect();
        let keep = bare
            .iter()
            .find(|id| self.panel().tabs().is_active(&PanelTab::Files(**id)))
            .or(bare.first())
            .copied();
        for id in bare.into_iter().filter(|id| Some(*id) != keep) {
            self.drop_files_tab(slot, id, cx);
            self.change_tabs(slot, TabChange::Close(PanelTab::Files(id)), cx);
        }
    }

    /// What the first crumb says: the name of the project the folder is
    /// for, or the folder's own.
    fn files_root_name(&self, folder: Option<&str>) -> String {
        let project = self
            .selected_thread()
            .map(|thread| thread.project_id.clone())
            .or_else(|| self.state.draft().cloned());
        self.shell()
            .projects
            .iter()
            .find(|shown| Some(&shown.id) == project.as_ref())
            .map(|shown| shown.title.clone())
            .or_else(|| paths::name(folder?).map(str::to_owned))
            .unwrap_or_default()
    }

    /// The tab of the panel at `slot` that a file read at `path` goes to: the one that
    /// shows it already, so no file is open twice, else the Files tab that asked for it,
    /// else a tab of its own.
    pub(super) fn tab_for_file(&self, slot: Slot, path: &str) -> PanelTab {
        let views = self.stage.panels.views(slot);
        if views.is_some_and(|views| views.files.contains_key(path)) {
            return PanelTab::File(path.to_owned());
        }
        let shows = |tab: &&FilesTab| {
            tab.preview
                .as_ref()
                .is_some_and(|file| file.path().as_ref() == path)
        };
        self.files_tabs(slot)
            .iter()
            .find(shows)
            .map(|tab| tab.id)
            .or_else(|| self.files_tab_awaiting(slot, path))
            .map_or_else(|| PanelTab::File(path.to_owned()), PanelTab::Files)
    }

    /// Shows a file that was read in the tab [`Self::tab_for_file`] picks in the panel at
    /// `slot`, and brings it forward. An open file takes what was read now.
    pub(super) fn open_file(
        &mut self,
        slot: Slot,
        path: String,
        file: FilePanel,
        cx: &mut Context<Self>,
    ) {
        let into = self.tab_for_file(slot, &path);
        let asked = self.files_tab_awaiting(slot, &path);
        let mut spare = None;
        if let Some(tab) = self
            .files_tabs_mut(slot)
            .iter_mut()
            .find(|tab| Some(tab.id) == asked)
            && let Some((_, relative)) = tab.pending.take()
        {
            if into == PanelTab::Files(tab.id) {
                tab.panel
                    .update(cx, |panel, cx| panel.show_file(&relative, cx));
            } else if tab.preview.is_none() && tab.panel.read(cx).location().is_none() {
                // It opened only to pick this file, as upstream's file
                // explorer, which goes as a file opens from it.
                spare = Some(tab.id);
            }
        }
        let old = match &into {
            PanelTab::Files(id) => self
                .files_tabs_mut(slot)
                .iter_mut()
                .find(|tab| tab.id == *id)
                .and_then(|tab| tab.preview.replace(file)),
            _ => {
                let views = self.stage.panels.views_mut(slot);
                views.files.insert(path, file)
            }
        };
        if let Some(old) = old {
            self.leave_file(old.save_target(), cx);
        }
        self.open_tab(slot, into, cx);
        if let Some(id) = spare {
            self.drop_files_tab(slot, id, cx);
            self.change_tabs(slot, TabChange::Close(PanelTab::Files(id)), cx);
        }
        cx.notify();
    }

    /// The tree spans from the drag position to the tool panel's right edge.
    pub(super) fn drag_files_pane(&mut self, x: Pixels, cx: &mut Context<Self>) {
        let (Some(tab), Some((right, available))) = (
            self.active_files_tab(),
            self.stage.chrome.docks.tools_right_and_width(),
        ) else {
            return;
        };
        let panel = tab.panel.clone();
        self.stage.panels.files_pane_dragged = true;
        panel.update(cx, |panel, cx| {
            panel.set_pane_width(right - x, available, cx)
        });
    }

    /// Keeps the open folders of the Files tab `id`, or of the one that
    /// shows, and its tree beside a file for the next launch.
    pub(super) fn keep_files_tab(&mut self, id: Option<u64>, cx: &mut Context<Self>) {
        let panel = match id {
            Some(id) => self.files_panel(id),
            None => self.active_files_tab().map(|tab| tab.panel.clone()),
        };
        if let Some(panel) = panel {
            let kept = panel.read(cx).kept();
            prefs::set_files(kept, cx);
        }
    }

    /// Reads the trees again once the agent may have changed the files.
    pub(super) fn sync_files_changes(&mut self, cx: &mut Context<Self>) {
        let change = self.stage.conversations.main.read(cx).folder_change_key();
        for tab in self.files_tabs(self.panel().slot()) {
            tab.panel
                .update(cx, |panel, cx| panel.set_mutation(change.clone(), cx));
        }
    }

    pub(super) fn files_event(
        &mut self,
        id: u64,
        event: &FilesEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(folder) = self
            .files_panel(id)
            .and_then(|panel| panel.read(cx).folder().map(str::to_owned))
        else {
            return;
        };
        match event {
            FilesEvent::List(listing) => {
                let Some(backend) = self.backend() else {
                    return;
                };
                let answer =
                    backend.call::<_, ListEntriesResult>(LIST_ENTRIES, listing.input.clone());
                let (folder, listed, ticket) =
                    (folder, listing.folder().to_owned(), listing.ticket);
                cx.spawn(async move |this, cx| {
                    let answer = answer.await.unwrap_or(Err(RpcError::Interrupted));
                    let is_missing = matches!(
                        &answer,
                        Err(RpcError::Failed(error)) if error["failure"] == ROOT_NOT_FOUND
                    );
                    let result = answer.map_err(|error| error.to_string());
                    let _ = this.update(cx, |this, cx| {
                        let server = this.servers().active_key().cloned();
                        let project = server.and_then(|server| this.project_in(&server, &folder));
                        let is_missing = is_missing && project.is_some();
                        if let Some(panel) = this.files_panel(id) {
                            panel.update(cx, |panel, cx| {
                                panel.set_folder_missing(is_missing);
                                panel.receive(&folder, &listed, ticket, result, cx)
                            });
                        }
                    });
                })
                .detach();
            }
            FilesEvent::Search(ticket, input) => {
                let Some(backend) = self.backend() else {
                    return;
                };
                let answer = backend.call::<_, SearchEntriesResult>(SEARCH_ENTRIES, input.clone());
                let ticket = *ticket;
                cx.spawn(async move |this, cx| {
                    let result = match answer.await {
                        Ok(result) => result.map_err(|error| error.to_string()),
                        Err(_) => Err(RpcError::Interrupted.to_string()),
                    };
                    let _ = this.update(cx, |this, cx| {
                        if let Some(panel) = this.files_panel(id) {
                            panel.update(cx, |panel, cx| {
                                panel.receive_search(&folder, ticket, result, cx)
                            });
                        }
                    });
                })
                .detach();
            }
            FilesEvent::Open(path) => {
                let file = FileLink {
                    path: paths::join(&folder, path),
                    line: None,
                };
                // Text read for this path shows in the tab, not its own.
                if let Some(tab) = self.files_tab_mut(id) {
                    tab.pending = Some((file.path.clone(), path.clone()));
                }
                self.open_from_files_tab(file, Some(folder), window, cx);
            }
            FilesEvent::Folder => {
                let tab = self.files_tab_mut(id);
                if let Some(file) = tab.and_then(|tab| tab.preview.take()) {
                    self.leave_file(file.save_target(), cx);
                }
                cx.notify();
            }
            FilesEvent::ChangeFolder => self.change_shown_project_folder(window, cx),
            FilesEvent::Kept => self.keep_files_tab(Some(id), cx),
            FilesEvent::CopyMention(path) => {
                tern_ui::copy_feedback::copy_from_menu(
                    ClipboardItem::new_string(tern_composer::composer_menu::file_link(path)),
                    window,
                    cx,
                );
            }
            FilesEvent::OpenInBrowser(path) => {
                let path = paths::join(&folder, path);
                self.open_file_in_browser_tab(&path, Some(&folder), window, cx);
            }
            FilesEvent::AddToChat(path) => self
                .stage
                .conversations
                .main
                .update(cx, |view, cx| view.add_file_mention(path, window, cx)),
        }
    }

    /// The Files tab `id` of the panel on screen, if it is open.
    pub(super) fn render_files_tab(
        &mut self,
        id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let tab = self.files_tab(id)?;
        let tree = tab.panel.clone();
        let file = match tree.read(cx).previewing() && tab.preview.is_some() {
            true => Some(self.shown_file(id, window, cx)?),
            false => None,
        };
        let room = self.stage.chrome.docks.tools_right_and_width();
        let shown = files_tab::FilesTab {
            id,
            tree,
            file,
            room: room.map(|(_, width)| width),
            dragged: self.stage.panels.files_pane_dragged,
        };
        Some(files_tab::render(shown, cx))
    }

    /// The file that the Files tab `id` shows beside its tree, drawn now.
    fn shown_file(
        &mut self,
        id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<ShownFile> {
        let menu = self.file_menu(cx);
        let focus = self.stage.panels.file_focus.clone();
        let file = self.files_tab_mut(id)?.preview.as_mut()?;
        let parts = file.render_parts(menu, &focus, window, cx);
        Some(ShownFile {
            actions: parts.actions,
            notice: parts.notice,
            body: parts.body,
            key_context: file_panel::CONTEXT,
            focus,
        })
    }
}

#[cfg(test)]
mod header_tests;
#[cfg(test)]
mod tab_tests;

#[cfg(test)]
mod tests {
    use gpui_kit::component::Root;
    use gpui_kit::{AppContext as _, TestAppContext};
    use tern_connections::{local_server, saved};
    use tern_conversation_view::file_panel::FilePanel;
    use tern_core::panel::PanelTab;

    use super::Workspace;
    use crate::prefs;

    #[test]
    fn a_file_shows_in_one_tab() {
        crate::workspace::test_support::run_in_scratch(concat!(
            module_path!(),
            "::one_tab_in_scratch"
        ));
    }

    #[gpui_kit::test]
    #[ignore = "runs in the subprocess with a scratch home"]
    fn one_tab_in_scratch(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            prefs::install(
                prefs::Prefs {
                    dismissed_local: [local_server::home_origin(local_server::DEFAULT_PORT)].into(),
                    ..Default::default()
                },
                cx,
            );
        });
        let mut made = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| Workspace::new(saved::Saved::default(), window, cx));
            made = Some(view.clone());
            Root::new(view, window, cx)
        });
        let workspace = made.unwrap();
        let read = |path: &str| FilePanel::new(path.into(), None, String::new(), false);
        cx.update(|window, cx| {
            workspace.update(cx, |workspace, cx| {
                let pick = |workspace: &mut Workspace, id: u64, name: &str, cx: &mut _| {
                    let path = format!("/project/{name}");
                    workspace.files_tab_mut(id).unwrap().pending =
                        Some((path.clone(), name.to_owned()));
                    let file = read(&path);
                    workspace.open_file(workspace.panel().slot(), path, file, cx);
                };
                workspace.open_files_tab(window, cx);
                pick(workspace, 1, "a.rs", cx);
                // Every Files tab shows a file, so another opens, and it
                // takes the file picked in it.
                workspace.open_files_tab(window, cx);
                pick(workspace, 2, "b.rs", cx);
                let two = [PanelTab::Files(1), PanelTab::Files(2)];
                assert_eq!(workspace.panel().tabs().tabs(), two);
                // A file open in the first comes forward there, and the tab
                // it was picked in, which shows nothing, closes.
                workspace.open_files_tab(window, cx);
                pick(workspace, 3, "a.rs", cx);
                assert_eq!(workspace.panel().tabs().tabs(), two);
                assert!(workspace.panel().tabs().is_active(&two[0]));
                // One that shows a file keeps it.
                pick(workspace, 1, "b.rs", cx);
                assert_eq!(workspace.panel().tabs().tabs(), two);
                assert!(workspace.panel().tabs().is_active(&two[1]));
                let kept = workspace.files_tab(1).unwrap().preview.as_ref().unwrap();
                assert_eq!(kept.name().as_ref(), "a.rs");
                // The file picker and links bring the same tab forward.
                let slot = workspace.panel().slot();
                workspace.open_file(slot, "/project/a.rs".into(), read("/project/a.rs"), cx);
                assert_eq!(workspace.panel().tabs().tabs(), two);
                assert!(workspace.panel().tabs().is_active(&two[0]));
                // A file in a tab of its own is found from a Files tab too.
                let own = PanelTab::File("/project/c.rs".into());
                workspace.open_file(slot, "/project/c.rs".into(), read("/project/c.rs"), cx);
                pick(workspace, 1, "c.rs", cx);
                assert_eq!(workspace.panel().tabs().tabs().last(), Some(&own));
                assert_eq!(workspace.panel().tabs().tabs().len(), 3);
                assert!(workspace.panel().tabs().is_active(&own));
            });
        });
    }
}
