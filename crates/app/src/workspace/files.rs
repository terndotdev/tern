//! The Files tabs: the tree of the folder of the thread on screen, listed by
//! its server, so a server on another machine lists its own files. A file
//! opened from one opens as a link to it does, and text shows in the tab
//! itself, so several tabs keep several files open.

use tern_conversation::file_links::FileLink;
use tern_conversation_view::file_panel::FilePanel;
use tern_core::RpcError;
use tern_core::panel::PanelTab;
use tern_explorer_view::panel::{FilesEvent, FilesPanel, absolute_path};
use tern_protocol::project::{
    LIST_ENTRIES, ListEntriesResult, SEARCH_ENTRIES, SearchEntriesResult,
};

use super::*;

/// What a drag on the edge of the tree beside a file carries.
pub(super) struct FilesPaneResize;

/// One Files tab.
pub(super) struct FilesTab {
    /// The number it took as it opened, which its [`PanelTab::Files`] names.
    pub(super) id: u64,
    panel: Entity<FilesPanel>,
    /// The file it shows beside its tree.
    pub(super) preview: Option<FilePanel>,
    /// The file it asked to open, by its path on the server and from the
    /// folder, until it is read.
    pending: Option<(String, String)>,
    _events: Subscription,
}

impl Workspace {
    /// Shows a Files tab with the keys on its rows. One that shows only its
    /// tree comes forward; while every one shows a file, a new one opens, to
    /// pick another file in.
    pub(super) fn open_files_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.place_files_tab(window, cx) else {
            return;
        };
        self.sync_files_tabs(cx);
        if let Some(tab) = self.files_tab(id) {
            let focus = tab.panel.focus_handle(cx);
            window.focus(&focus, cx);
        }
        cx.notify();
    }

    /// Puts the Files tab [`Self::open_files_tab`] shows in the panel, for
    /// [`Self::sync_files_tabs`] to tell it its folder, and returns its
    /// number. None when the user hid the tool.
    pub(super) fn place_files_tab(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<u64> {
        let bare = |tab: &&FilesTab| tab.preview.is_none();
        let id = match self.panel.files_tabs.iter().find(bare) {
            Some(tab) => tab.id,
            None => self.add_files_tab(window, cx),
        };
        let tab = PanelTab::Files(id);
        self.panel
            .tabs
            .open(tab.clone(), &prefs::get(cx).panel_tools);
        if !self.panel.tabs.contains(&tab) {
            // The user hid the tool.
            self.drop_files_tab(id, cx);
            return None;
        }
        Some(id)
    }

    /// Makes a Files tab, not in the strip yet, and returns its number.
    fn add_files_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) -> u64 {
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
        self.panel.files_tabs.push(FilesTab {
            id,
            panel,
            preview: None,
            pending: None,
            _events: events,
        });
        id
    }

    /// The Files tab that took the number `id`, if it is open.
    pub(super) fn files_tab(&self, id: u64) -> Option<&FilesTab> {
        self.panel.files_tabs.iter().find(|tab| tab.id == id)
    }

    /// The tree of the Files tab that took the number `id`, in any thread's
    /// panel: what it asked for can arrive after the user left its thread.
    fn files_panel(&self, id: u64) -> Option<Entity<FilesPanel>> {
        self.all_panels()
            .flat_map(|own| &own.files_tabs)
            .find(|tab| tab.id == id)
            .map(|tab| tab.panel.clone())
    }

    /// The Files tab that shows.
    fn active_files_tab(&self) -> Option<&FilesTab> {
        match self.panel.tabs.active()? {
            PanelTab::Files(id) => self.files_tab(*id),
            _ => None,
        }
    }

    /// The Files tab that asked to open the file at `path` on the server.
    pub(super) fn files_tab_awaiting(&self, path: &str) -> Option<u64> {
        self.panel
            .files_tabs
            .iter()
            .find(|tab| tab.pending.as_ref().is_some_and(|(file, _)| file == path))
            .map(|tab| tab.id)
    }

    /// Lets go of a Files tab. The last edits of its file are written.
    pub(super) fn drop_files_tab(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(index) = self.panel.files_tabs.iter().position(|tab| tab.id == id) {
            let tab = self.panel.files_tabs.remove(index);
            if let Some(file) = tab.preview {
                self.flush_file(file.save_target(), cx);
            }
        }
    }

    /// Tells the Files tabs which folder to show: the thread's worktree or
    /// project folder, or the project a new thread starts in.
    pub(super) fn sync_files_tabs(&mut self, cx: &mut Context<Self>) {
        if self.panel.files_tabs.is_empty() {
            return;
        }
        let folder = self.thread_folder().or_else(|| self.draft_root());
        let name = self.files_root_name(folder.as_deref());
        let here = self.on_this_mac();
        let change = self.thread_view.read(cx).folder_change_key();
        let mut left = Vec::new();
        for tab in &mut self.panel.files_tabs {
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
            self.flush_file(file.save_target(), cx);
        }
        self.close_spare_files_tabs(cx);
    }

    /// Keeps one of the Files tabs that show only a tree, the one on screen
    /// if it is one. The folder changed under their files, so they are all
    /// the same tree now.
    fn close_spare_files_tabs(&mut self, cx: &mut Context<Self>) {
        let bare: Vec<u64> = self
            .panel
            .files_tabs
            .iter()
            .filter(|tab| tab.preview.is_none())
            .map(|tab| tab.id)
            .collect();
        let keep = bare
            .iter()
            .find(|id| self.panel.tabs.is_active(&PanelTab::Files(**id)))
            .or(bare.first())
            .copied();
        for id in bare.into_iter().filter(|id| Some(*id) != keep) {
            self.drop_files_tab(id, cx);
            self.panel.tabs.close(&PanelTab::Files(id));
        }
    }

    /// What the first crumb says: the name of the project the folder is
    /// for, or the folder's own.
    fn files_root_name(&self, folder: Option<&str>) -> String {
        let project = self
            .selected_thread()
            .map(|thread| thread.project_id.clone())
            .or_else(|| self.draft.clone());
        self.shell()
            .projects
            .iter()
            .find(|shown| Some(&shown.id) == project.as_ref())
            .map(|shown| shown.title.clone())
            .or_else(|| {
                let folder = folder?.trim_end_matches('/');
                folder.rsplit('/').next().map(str::to_owned)
            })
            .unwrap_or_default()
    }

    /// The tab a file read at `path` goes to: the one that shows it already,
    /// so no file is open twice, else the Files tab that asked for it, else
    /// a tab of its own.
    pub(super) fn tab_for_file(&self, path: &str) -> PanelTab {
        if self.panel.files.contains_key(path) {
            return PanelTab::File(path.to_owned());
        }
        let shows = |tab: &&FilesTab| {
            tab.preview
                .as_ref()
                .is_some_and(|file| file.path().as_ref() == path)
        };
        self.panel
            .files_tabs
            .iter()
            .find(shows)
            .map(|tab| tab.id)
            .or_else(|| self.files_tab_awaiting(path))
            .map_or_else(|| PanelTab::File(path.to_owned()), PanelTab::Files)
    }

    /// Shows a file that was read in the tab [`Self::tab_for_file`] picks,
    /// and brings it forward. An open file takes what was read now.
    pub(super) fn open_file(&mut self, path: String, file: FilePanel, cx: &mut Context<Self>) {
        let into = self.tab_for_file(&path);
        let asked = self.files_tab_awaiting(&path);
        let mut spare = None;
        if let Some(tab) = self
            .panel
            .files_tabs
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
                .panel
                .files_tabs
                .iter_mut()
                .find(|tab| tab.id == *id)
                .and_then(|tab| tab.preview.replace(file)),
            _ => self.panel.files.insert(path, file),
        };
        if let Some(old) = old {
            self.flush_file(old.save_target(), cx);
        }
        self.panel.tabs.open(into, &prefs::get(cx).panel_tools);
        if let Some(id) = spare {
            self.drop_files_tab(id, cx);
            self.panel.tabs.close(&PanelTab::Files(id));
        }
        cx.notify();
    }

    /// A Files tab: the tree alone, or under the crumbs of the folder
    /// they went to, or beside the file it shows.
    pub(super) fn render_files_tab(
        &mut self,
        id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let tab = self.files_tab(id)?;
        let panel = tab.panel.clone();
        let previewing = panel.read(cx).previewing() && tab.preview.is_some();
        if !previewing {
            let subheader = panel.update(cx, |panel, cx| panel.render_subheader(Vec::new(), cx));
            return Some(
                v_flex()
                    .id(("files-tab", id))
                    .size_full()
                    .children(subheader)
                    .child(div().flex_1().min_h_0().child(panel))
                    .into_any_element(),
            );
        }
        let menu = self.file_menu(cx);
        let file = self
            .panel
            .files_tabs
            .iter_mut()
            .find(|tab| tab.id == id)?
            .preview
            .as_mut()?;
        let parts = file.render_parts(menu, &self.file_focus, window, cx);
        let subheader = panel.update(cx, |panel, cx| panel.render_subheader(parts.actions, cx));
        // A tool panel made narrower takes from the tree before the file, so
        // the file and its find bar keep room to show.
        let available = self
            .docks
            .as_ref()
            .map(|layout| layout.tools_right_and_width().1);
        let (explorer, width) = {
            let panel = panel.read(cx);
            let width = available.map_or(panel.pane_width(), |available| {
                panel.pane_width_within(available)
            });
            (panel.explorer_open(), width)
        };
        let border = cx.theme().border.opacity(0.6);
        let dragging = self.files_pane_dragged;
        let pane = explorer.then(|| {
            div()
                .relative()
                .flex_none()
                .w(width)
                .h_full()
                .border_l_1()
                .border_color(border)
                .child(panel.clone())
                .child(
                    // The tree's left edge, dragged to resize it.
                    right_panel::resize_edge("files-pane-edge", dragging, cx)
                        .left(px(-3.))
                        .on_drag(FilesPaneResize, |_, _, _, cx| {
                            cx.new(|_| right_panel::NoDragImage)
                        })
                        .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                            if event.click_count() == 2
                                && let Some(tab) = this.files_tab(id)
                            {
                                tab.panel
                                    .clone()
                                    .update(cx, |panel, cx| panel.reset_pane_width(cx));
                            }
                        })),
                )
        });
        Some(
            v_flex()
                .id(("files-tab", id))
                .size_full()
                .children(subheader)
                .children(parts.notice)
                .child(
                    h_flex()
                        .flex_1()
                        .min_h_0()
                        .child(
                            div()
                                .key_context(file_panel::CONTEXT)
                                .track_focus(&self.file_focus)
                                .flex_1()
                                .min_w_0()
                                .h_full()
                                .child(parts.body),
                        )
                        .children(pane),
                )
                .into_any_element(),
        )
    }

    /// The tree spans from the drag position to the tool panel's right edge.
    pub(super) fn drag_files_pane(&mut self, x: Pixels, cx: &mut Context<Self>) {
        let (Some(tab), Some(layout)) = (self.active_files_tab(), &self.docks) else {
            return;
        };
        let panel = tab.panel.clone();
        let (right, available) = layout.tools_right_and_width();
        self.files_pane_dragged = true;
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
        let change = self.thread_view.read(cx).folder_change_key();
        for tab in &self.panel.files_tabs {
            tab.panel
                .update(cx, |panel, cx| panel.set_mutation(change.clone(), cx));
        }
    }

    fn files_event(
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
                    let result = match answer.await {
                        Ok(result) => result.map_err(|error| error.to_string()),
                        Err(_) => Err(RpcError::Interrupted.to_string()),
                    };
                    let _ = this.update(cx, |this, cx| {
                        if let Some(panel) = this.files_panel(id) {
                            panel.update(cx, |panel, cx| {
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
                    path: absolute_path(&folder, path),
                    line: None,
                };
                // Text read for this path shows in the tab, not its own.
                if let Some(tab) = self.panel.files_tabs.iter_mut().find(|tab| tab.id == id) {
                    tab.pending = Some((file.path.clone(), path.clone()));
                }
                self.open_in_tern(file, Some(folder), window, cx);
            }
            FilesEvent::Folder => {
                let tab = self.panel.files_tabs.iter_mut().find(|tab| tab.id == id);
                if let Some(file) = tab.and_then(|tab| tab.preview.take()) {
                    self.flush_file(file.save_target(), cx);
                }
                cx.notify();
            }
            FilesEvent::Kept => self.keep_files_tab(Some(id), cx),
            FilesEvent::CopyMention(path) => {
                tern_ui::copy_feedback::copy_from_menu(
                    ClipboardItem::new_string(tern_composer::composer_menu::file_link(path)),
                    window,
                    cx,
                );
            }
            FilesEvent::OpenInBrowser(path) => {
                let place = tern_preview::address::Place {
                    folder: Some(std::path::Path::new(&folder)),
                    this_mac: self.on_this_mac(),
                };
                let path = absolute_path(&folder, path);
                match tern_preview::address::open_file(std::path::Path::new(&path), place) {
                    Ok(target) => self.open_in_preview(target, window, cx),
                    Err(error) => {
                        self.error = tern_preview_view::text::t(cx)
                            .address_error(&error)
                            .map(Into::into);
                        cx.notify();
                    }
                }
            }
            FilesEvent::AddToChat(path) => self
                .thread_view
                .update(cx, |view, cx| view.add_file_mention(path, window, cx)),
        }
    }
}

#[cfg(test)]
mod header_tests;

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
                    let tab = workspace
                        .panel
                        .files_tabs
                        .iter_mut()
                        .find(|tab| tab.id == id);
                    tab.unwrap().pending = Some((path.clone(), name.to_owned()));
                    let file = read(&path);
                    workspace.open_file(path, file, cx);
                };
                workspace.open_files_tab(window, cx);
                pick(workspace, 1, "a.rs", cx);
                // Every Files tab shows a file, so another opens, and it
                // takes the file picked in it.
                workspace.open_files_tab(window, cx);
                pick(workspace, 2, "b.rs", cx);
                let two = [PanelTab::Files(1), PanelTab::Files(2)];
                assert_eq!(workspace.panel.tabs.tabs(), two);
                // A file open in the first comes forward there, and the tab
                // it was picked in, which shows nothing, closes.
                workspace.open_files_tab(window, cx);
                pick(workspace, 3, "a.rs", cx);
                assert_eq!(workspace.panel.tabs.tabs(), two);
                assert!(workspace.panel.tabs.is_active(&two[0]));
                // One that shows a file keeps it.
                pick(workspace, 1, "b.rs", cx);
                assert_eq!(workspace.panel.tabs.tabs(), two);
                assert!(workspace.panel.tabs.is_active(&two[1]));
                let kept = workspace.files_tab(1).unwrap().preview.as_ref().unwrap();
                assert_eq!(kept.name().as_ref(), "a.rs");
                // The file picker and links bring the same tab forward.
                workspace.open_file("/project/a.rs".into(), read("/project/a.rs"), cx);
                assert_eq!(workspace.panel.tabs.tabs(), two);
                assert!(workspace.panel.tabs.is_active(&two[0]));
                // A file in a tab of its own is found from a Files tab too.
                let own = PanelTab::File("/project/c.rs".into());
                workspace.open_file("/project/c.rs".into(), read("/project/c.rs"), cx);
                pick(workspace, 1, "c.rs", cx);
                assert_eq!(workspace.panel.tabs.tabs().last(), Some(&own));
                assert_eq!(workspace.panel.tabs.tabs().len(), 3);
                assert!(workspace.panel.tabs.is_active(&own));
            });
        });
    }
}
