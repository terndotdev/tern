//! The Files tab: the tree of the folder of the thread on screen, listed by
//! its server, so a server on another machine lists its own files. A file
//! opened from it opens as a link to it does.

use tern_conversation::file_links::FileLink;
use tern_conversation_view::file_panel::FilePanel;
use tern_core::RpcError;
use tern_core::panel::{PanelTab, ToolTab};
use tern_explorer_view::panel::{FilesEvent, FilesPanel, absolute_path};
use tern_protocol::project::{
    LIST_ENTRIES, ListEntriesResult, SEARCH_ENTRIES, SearchEntriesResult,
};

use super::*;

/// What a drag on the edge of the tree beside a file carries.
pub(super) struct FilesPaneResize;

impl Workspace {
    /// Shows the Files tab with the keys on its rows, or brings it forward.
    pub(super) fn open_files_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let tab = PanelTab::Tool(ToolTab::Explorer);
        if self.files_tab.is_none() {
            let kept = prefs::get(cx).files;
            let panel = cx.new(|cx| {
                let mut panel = FilesPanel::new(window, cx);
                panel.restore(kept);
                panel
            });
            let events = cx.subscribe_in(&panel, window, |this, _, event, window, cx| {
                this.files_event(event, window, cx)
            });
            self.files_tab = Some((panel, events));
        }
        self.panel_tabs
            .open(tab.clone(), &prefs::get(cx).panel_tools);
        if !self.panel_tabs.contains(&tab) {
            // The user hid the tool.
            self.files_tab = None;
            return;
        }
        self.sync_files_tab(cx);
        if let Some((panel, _)) = &self.files_tab {
            let focus = panel.focus_handle(cx);
            window.focus(&focus, cx);
        }
        cx.notify();
    }

    /// Tells the Files tab, if open, which folder to show: the thread's
    /// worktree or project folder, or the project a new thread starts in.
    pub(super) fn sync_files_tab(&mut self, cx: &mut Context<Self>) {
        let Some((panel, _)) = &self.files_tab else {
            return;
        };
        let folder = self.thread_folder().or_else(|| self.draft_root());
        let name = self.files_root_name(folder.as_deref());
        let here = self.on_this_mac();
        let change = self.thread_view.read(cx).folder_change_key();
        let previewing = panel.update(cx, |panel, cx| {
            panel.set_folder(folder, here, cx);
            panel.set_browser(tern_preview_view::host::SUPPORTED);
            panel.set_root_name(name);
            panel.set_mutation(change, cx);
            panel.previewing()
        });
        if !previewing && let Some(file) = self.files_preview.take() {
            self.flush_file(file.save_target(), cx);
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

    /// Takes a file read for the Files tab, when it is the one the tab
    /// asked for; any other file opens in its own tab.
    pub(super) fn take_files_preview(
        &mut self,
        path: &str,
        file: FilePanel,
        cx: &mut Context<Self>,
    ) -> Option<FilePanel> {
        let pending = self.files_pending.as_ref();
        let (Some((panel, _)), Some((absolute, relative))) = (&self.files_tab, pending) else {
            return Some(file);
        };
        if absolute != path {
            return Some(file);
        }
        let (panel, relative) = (panel.clone(), relative.clone());
        self.files_pending = None;
        if let Some(old) = self.files_preview.replace(file) {
            self.flush_file(old.save_target(), cx);
        }
        panel.update(cx, |panel, cx| panel.show_file(&relative, cx));
        self.panel_tabs.open(
            PanelTab::Tool(ToolTab::Explorer),
            &prefs::get(cx).panel_tools,
        );
        cx.notify();
        None
    }

    /// The Files tab: the tree alone, or under the crumbs of the folder
    /// they went to, or beside the file it shows.
    pub(super) fn render_files_tab(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let panel = self.files_tab.as_ref()?.0.clone();
        let previewing = panel.read(cx).previewing() && self.files_preview.is_some();
        if !previewing {
            let subheader = panel.update(cx, |panel, cx| panel.render_subheader(Vec::new(), cx));
            return Some(
                v_flex()
                    .size_full()
                    .children(subheader)
                    .child(div().flex_1().min_h_0().child(panel))
                    .into_any_element(),
            );
        }
        let menu = self.file_menu(cx);
        let parts = self.files_preview.as_mut()?.render_parts(menu, window, cx);
        let subheader = panel.update(cx, |panel, cx| panel.render_subheader(parts.actions, cx));
        let (explorer, width) = {
            let panel = panel.read(cx);
            (panel.explorer_open(), panel.pane_width())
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
                        .on_click(cx.listener(|this, event: &ClickEvent, _, cx| {
                            if event.click_count() == 2
                                && let Some((panel, _)) = &this.files_tab
                            {
                                panel.update(cx, |panel, cx| panel.reset_pane_width(cx));
                            }
                        })),
                )
        });
        Some(
            v_flex()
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

    /// The tree's edge, dragged to `x`: the tree spans from there to the
    /// window's right edge, where the panel ends.
    pub(super) fn drag_files_pane(&mut self, x: Pixels, window: &Window, cx: &mut Context<Self>) {
        let Some((panel, _)) = &self.files_tab else {
            return;
        };
        let right = window.viewport_size().width;
        let available = self.panel_width(cx);
        self.files_pane_dragged = true;
        panel.update(cx, |panel, cx| {
            panel.set_pane_width(right - x, available, cx)
        });
    }

    /// Keeps the Files tab's open folders and its tree beside a file for the
    /// next launch.
    pub(super) fn keep_files_tab(&mut self, cx: &mut Context<Self>) {
        if let Some((panel, _)) = &self.files_tab {
            let kept = panel.read(cx).kept();
            prefs::set_files(kept, cx);
        }
    }

    /// Reads the tree again once the agent may have changed the files.
    pub(super) fn sync_files_changes(&mut self, cx: &mut Context<Self>) {
        let Some((panel, _)) = &self.files_tab else {
            return;
        };
        let change = self.thread_view.read(cx).folder_change_key();
        panel.update(cx, |panel, cx| panel.set_mutation(change, cx));
    }

    fn files_event(&mut self, event: &FilesEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(folder) = self
            .files_tab
            .as_ref()
            .and_then(|(panel, _)| panel.read(cx).folder().map(str::to_owned))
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
                        if let Some((panel, _)) = &this.files_tab {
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
                        if let Some((panel, _)) = &this.files_tab {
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
                self.files_pending = Some((file.path.clone(), path.clone()));
                self.open_in_tern(file, Some(folder), window, cx);
            }
            FilesEvent::Folder => {
                if let Some(file) = self.files_preview.take() {
                    self.flush_file(file.save_target(), cx);
                }
                cx.notify();
            }
            FilesEvent::Kept => self.keep_files_tab(cx),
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
                            .map(SharedString::from);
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
