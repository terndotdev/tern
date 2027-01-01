//! The Files tabs: the tree of the folder of the thread on screen, listed by
//! its server, so a server on another machine lists its own files. A file
//! opened from one opens as a link to it does, and text shows in the tab
//! itself, so several tabs keep several files open.

use tern_conversation::file_links::FileLink;
use tern_conversation_view::file_panel::FilePanel;
use tern_core::panel::PanelTab;
use tern_core::paths;
use tern_core::{RpcError, Unique};
use tern_explorer_view::files_tab::{self, ShownFile};
use tern_explorer_view::panel::{FilesEvent, FilesPanel};
use tern_protocol::project::{
    LIST_ENTRIES, ListEntriesResult, ROOT_NOT_FOUND, SEARCH_ENTRIES, SearchEntriesResult,
};

use super::*;
use crate::state::{OpenFileChange, PanelChange, Placed, Reply, Slot, TabChange};

pub(super) use tern_explorer_view::files_tab::FilesPaneResize;

/// The tree of a Files tab.
pub(super) struct Tree {
    /// What the tab's [`PanelTab::Files`] names.
    pub(super) id: Unique,
    pub(super) view: Entity<FilesPanel>,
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
        if let Some(tree) = self.tree(id) {
            let focus = tree.focus_handle(cx);
            window.focus(&focus, cx);
        }
        cx.notify();
    }

    /// Puts the Files tab that [`Self::open_files_tab`] shows in the panel at `slot`, and
    /// returns its number. None when the user hid the tool.
    pub(super) fn place_files_tab(
        &mut self,
        slot: Slot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Unique> {
        let reply = self.change_open_files(slot, OpenFileChange::Tree, cx);
        let Some(Reply::Tree(id)) = reply else {
            return None;
        };
        if self.tree(id).is_none() {
            let kept = prefs::get(cx).files;
            let view = cx.new(|cx| {
                let mut panel = FilesPanel::new(window, cx);
                panel.restore(kept);
                panel
            });
            let events = cx.subscribe_in(&view, window, move |this, _, event, window, cx| {
                this.files_event(id, event, window, cx)
            });
            self.stage.panels.views_mut(slot).trees.push(Tree {
                id,
                view,
                _events: events,
            });
            // A file can open beside it before the update ends, which a tree told of its
            // folder after that would let go.
            self.show_trees(cx);
        }
        Some(id)
    }

    /// Changes the files of the panel at `slot`, and gives what the state says of that.
    fn change_open_files(
        &mut self,
        slot: Slot,
        change: OpenFileChange,
        cx: &mut Context<Self>,
    ) -> Option<Reply> {
        let change = PanelChange::In(slot, TabChange::Files(change));
        self.take_for_reply(Input::Panel(change), cx)
    }

    /// The tree of the Files tab that took the number `id`, in any thread's
    /// panel: what it asked for can arrive after the user left its thread.
    pub(super) fn tree(&self, id: Unique) -> Option<&Entity<FilesPanel>> {
        let mut trees = self.all_views().flat_map(|views| &views.trees);
        trees.find(|tree| tree.id == id).map(|tree| &tree.view)
    }

    /// The tree of the Files tab that shows.
    fn active_tree(&self) -> Option<&Entity<FilesPanel>> {
        match self.panel().tabs().active()? {
            PanelTab::Files(id) => self.tree(*id),
            _ => None,
        }
    }

    /// Tells the trees on screen what they show.
    pub(super) fn show_trees(&self, cx: &mut Context<Self>) {
        let Some(trees) = self.state.trees() else {
            return;
        };
        let change = self.stage.conversations.main.read(cx).folder_change_key();
        for tree in trees.tabs.iter().filter_map(|id| self.tree(*id)) {
            tree.update(cx, |tree, cx| {
                tree.set_folder(trees.folder.clone(), trees.is_here, cx);
                tree.set_browser(tern_preview_view::host::SUPPORTED);
                tree.set_root_name(trees.name.clone());
                tree.set_mutation(change.clone(), cx);
            });
        }
    }

    /// Shows a file that was read for the panel at `slot`, in the tab that is for it, and
    /// brings it forward. An open file takes what was read now.
    pub(super) fn open_file(
        &mut self,
        slot: Slot,
        path: String,
        file: FilePanel,
        cx: &mut Context<Self>,
    ) {
        let target = file.save_target().cloned();
        let read = OpenFileChange::Read { path, target };
        let Some(Reply::Shows(placed)) = self.change_open_files(slot, read, cx) else {
            return;
        };
        let Placed { file: id, in_tree } = placed;
        self.stage.panels.views_mut(slot).files.insert(id, file);
        if let Some((tree, path)) = in_tree
            && let Some(tree) = self.tree(tree)
        {
            tree.update(cx, |tree, cx| tree.show_file(&path, cx));
        }
    }

    /// The tree spans from the drag position to the tool panel's right edge.
    pub(super) fn drag_files_pane(&mut self, x: Pixels, cx: &mut Context<Self>) {
        let (Some(tree), Some((right, available))) = (
            self.active_tree(),
            self.stage.chrome.docks.tools_right_and_width(),
        ) else {
            return;
        };
        let tree = tree.clone();
        self.stage.panels.files_pane_dragged = true;
        tree.update(cx, |tree, cx| tree.set_pane_width(right - x, available, cx));
    }

    /// Keeps the open folders of the Files tab `id`, or of the one that
    /// shows, and its tree beside a file for the next launch.
    pub(super) fn keep_files_tab(&mut self, id: Option<Unique>, cx: &mut Context<Self>) {
        let tree = match id {
            Some(id) => self.tree(id),
            None => self.active_tree(),
        };
        if let Some(tree) = tree {
            let kept = tree.read(cx).kept();
            prefs::set_files(kept, cx);
        }
    }

    /// Reads the trees again once the agent may have changed the files.
    pub(super) fn sync_files_changes(&mut self, cx: &mut Context<Self>) {
        let change = self.stage.conversations.main.read(cx).folder_change_key();
        for tree in self.views().iter().flat_map(|views| &views.trees) {
            tree.view
                .update(cx, |tree, cx| tree.set_mutation(change.clone(), cx));
        }
    }

    pub(super) fn files_event(
        &mut self,
        id: Unique,
        event: &FilesEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(folder) = self
            .tree(id)
            .and_then(|tree| tree.read(cx).folder().map(str::to_owned))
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
                        if let Some(panel) = this.tree(id) {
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
                        if let Some(panel) = this.tree(id) {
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
                let awaits = OpenFileChange::Await {
                    tree: id,
                    path: file.path.clone(),
                    relative: path.clone(),
                };
                self.change_open_files(self.panel().slot(), awaits, cx);
                self.open_from_files_tab(file, Some(folder), window, cx);
            }
            FilesEvent::Folder => {
                self.change_open_files(self.panel().slot(), OpenFileChange::Browsed(id), cx);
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
        id: Unique,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let tree = self.tree(id)?.clone();
        let file = match tree.read(cx).previewing() {
            true => self.shown_file(id, window, cx),
            false => None,
        };
        let room = self.stage.chrome.docks.tools_right_and_width();
        let shown = files_tab::FilesTab {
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
        id: Unique,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<ShownFile> {
        let menu = self.file_menu(cx);
        let focus = self.stage.panels.file_focus.clone();
        let file = self.file_in_tab_mut(&PanelTab::Files(id))?;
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
    use tern_core::Unique;
    use tern_core::panel::PanelTab;

    use super::Workspace;
    use crate::prefs;
    use crate::state::{OpenFileChange, TabChange};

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
                let pick = |workspace: &mut Workspace, tree: Unique, name: &str, cx: &mut _| {
                    let path = format!("/project/{name}");
                    let awaits = OpenFileChange::Await {
                        tree,
                        path: path.clone(),
                        relative: name.to_owned(),
                    };
                    workspace.change_tabs_here(TabChange::Files(awaits), cx);
                    let file = read(&path);
                    workspace.open_file(workspace.panel().slot(), path, file, cx);
                };
                // Opens a Files tab in front, and gives its number.
                let mut open = |workspace: &mut Workspace, cx: &mut _| {
                    workspace.open_files_tab(window, cx);
                    let Some(PanelTab::Files(id)) = workspace.panel().tabs().active() else {
                        panic!("a Files tab is in front");
                    };
                    *id
                };
                let one = open(workspace, cx);
                pick(workspace, one, "a.rs", cx);
                // Every Files tab shows a file, so another opens, and it
                // takes the file picked in it.
                let other = open(workspace, cx);
                pick(workspace, other, "b.rs", cx);
                let two = [one, other].map(PanelTab::Files);
                assert_eq!(workspace.panel().tabs().tabs(), two);
                // A file open in the first comes forward there, and the tab
                // it was picked in, which shows nothing, closes.
                let spare = open(workspace, cx);
                pick(workspace, spare, "a.rs", cx);
                assert_eq!(workspace.panel().tabs().tabs(), two);
                assert!(workspace.panel().tabs().is_active(&two[0]));
                // One that shows a file keeps it.
                pick(workspace, one, "b.rs", cx);
                assert_eq!(workspace.panel().tabs().tabs(), two);
                assert!(workspace.panel().tabs().is_active(&two[1]));
                let kept = workspace.file_in_tab(&two[0]).unwrap();
                assert_eq!(kept.name().as_ref(), "a.rs");
                // The file picker and links bring the same tab forward.
                let slot = workspace.panel().slot();
                workspace.open_file(slot, "/project/a.rs".into(), read("/project/a.rs"), cx);
                assert_eq!(workspace.panel().tabs().tabs(), two);
                assert!(workspace.panel().tabs().is_active(&two[0]));
                // A file in a tab of its own is found from a Files tab too.
                let own = PanelTab::File("/project/c.rs".into());
                workspace.open_file(slot, "/project/c.rs".into(), read("/project/c.rs"), cx);
                pick(workspace, one, "c.rs", cx);
                assert_eq!(workspace.panel().tabs().tabs().last(), Some(&own));
                assert_eq!(workspace.panel().tabs().tabs().len(), 3);
                assert!(workspace.panel().tabs().is_active(&own));
            });
        });
    }
}
