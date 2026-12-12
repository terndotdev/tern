//! The archive: a page in place of the conversation that lists the archived
//! threads, to restore or delete them.

use gpui_kit::component::menu::ContextMenuExt as _;
use tern_core::RpcError;
use tern_protocol::shell::{ArchivedShellSnapshot, GET_ARCHIVED_SHELL};
use tern_ui::look::SkeletonShape::{Line, Pill};

use super::*;

/// The page's key context, where Esc goes back.
pub const CONTEXT: &str = "ArchivePage";

#[derive(Default)]
pub(super) struct ArchivePage {
    snapshot: Option<ArchivedShellSnapshot>,
    error: Option<String>,
    read: Option<Task<()>>,
}

impl ArchivePage {
    fn shows_skeleton(&self) -> bool {
        self.snapshot.is_none() && self.error.is_none()
    }

    fn finish(&mut self, result: Result<ArchivedShellSnapshot, RpcError>) {
        match result {
            Ok(snapshot) => {
                self.snapshot = Some(snapshot);
                self.error = None;
            }
            Err(error) => self.error = Some(error.to_string()),
        }
    }
}

impl Workspace {
    /// Shows the archive in place of the conversation and its panel.
    pub(super) fn open_archive(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.archive.is_some() {
            return;
        }
        self.error = None;
        self.archive = Some(ArchivePage::default());
        self.read_archive(cx);
        // The archive takes a page's place, and going back goes where the
        // page would have.
        self.focus_before_archive = match self.listing.take() {
            Some(_) => self.focus_before_listing.take(),
            None => window.focused(cx),
        };
        self.archive_focus.focus(window, cx);
        cx.notify();
    }

    /// Read again after a shell change, keeping the last snapshot in place.
    pub(super) fn read_archive(&mut self, cx: &mut Context<Self>) {
        let answer = self.backend().map(|backend| {
            backend.call::<_, ArchivedShellSnapshot>(GET_ARCHIVED_SHELL, serde_json::json!({}))
        });
        let Some(page) = self.archive.as_mut() else {
            return;
        };
        let Some(answer) = answer else {
            page.finish(Err(RpcError::Interrupted));
            return;
        };
        // Closing the page, leaving the server, or requesting a newer
        // snapshot drops this task before it can apply an old response.
        page.read = Some(cx.spawn(async move |this, cx| {
            let result = answer.await.unwrap_or(Err(RpcError::Interrupted));
            let _ = this.update(cx, |this, cx| {
                if let Some(page) = this.archive.as_mut() {
                    page.finish(result);
                    page.read = None;
                    cx.notify();
                }
            });
        }));
        cx.notify();
    }

    /// Goes back from the archive to the view it replaced.
    pub(super) fn close_archive(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.archive.take().is_none() {
            return;
        }
        match self.focus_before_archive.take() {
            Some(before) => before.focus(window, cx),
            None => self.focus_handle.focus(window, cx),
        }
        cx.notify();
    }

    /// Opens the archive, or goes back from it.
    pub(super) fn toggle_archive(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.archive.is_some() {
            self.close_archive(window, cx);
        } else {
            self.open_archive(window, cx);
        }
    }

    /// Leaves the archive, the Pull Requests page or the Issues page for a
    /// view the user picked elsewhere, such as a thread in the sidebar,
    /// which takes focus itself.
    pub(super) fn leave_page(&mut self) {
        self.archive = None;
        self.focus_before_archive = None;
        self.listing = None;
        self.focus_before_listing = None;
    }

    /// Whether a page shows in place of the conversation.
    pub(super) fn page_shows(&self) -> bool {
        self.archive.is_some() || self.listing.is_some()
    }

    pub(super) fn render_archive_page(
        &self,
        archive: &ArchivePage,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let groups: Vec<AnyElement> = self
            .shell()
            .projects
            .iter()
            .filter_map(|project| {
                let threads = archive::threads(archive.snapshot.as_ref()?, &project.id);
                (!threads.is_empty()).then(|| {
                    v_flex()
                        .gap_1()
                        .child(
                            div()
                                .px_2()
                                .text_xs()
                                .text_color(muted)
                                .child(project.title.clone()),
                        )
                        .children(
                            threads
                                .into_iter()
                                .map(|thread| self.archived_row(thread, cx)),
                        )
                        .into_any_element()
                })
            })
            .collect();
        let (theme, t) = (cx.theme(), sidebar_text(cx));
        let note = if archive.shows_skeleton() {
            Some(archive_skeleton(t.loading_archive, cx).into_any_element())
        } else if archive.snapshot.is_some() && groups.is_empty() {
            Some(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(t.no_archived_threads)
                    .into_any_element(),
            )
        } else {
            None
        };
        let error = archive.error.as_ref().map(|error| {
            h_flex()
                .gap_2()
                .text_sm()
                .child(div().flex_1().min_w_0().child(error.clone()))
                .child(
                    Button::new("archive-retry")
                        .ghost()
                        .xsmall()
                        .label(t.retry_archive)
                        .loading(archive.read.is_some())
                        .on_click(cx.listener(|this, _, _, cx| this.read_archive(cx))),
                )
        });
        v_flex()
            .key_context(CONTEXT)
            .track_focus(&self.archive_focus)
            .on_action(cx.listener(|this, _: &crate::CloseArchive, window, cx| {
                this.close_archive(window, cx)
            }))
            .flex_1()
            .min_w_0()
            .h_full()
            .child(
                h_flex()
                    .flex_none()
                    .h(px(48.))
                    .px_3()
                    .gap_3()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(div().text_sm().child(t.archived_threads)),
            )
            .child(
                div()
                    .id("archive-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(
                        v_flex()
                            .w_full()
                            .max_w(px(720.))
                            .mx_auto()
                            .px_6()
                            .py_4()
                            .gap_4()
                            .children(error)
                            .children(note)
                            .children(groups),
                    ),
            )
    }

    fn archived_row(&self, thread: &ThreadShell, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (restore_id, menu_id, title, workspace) = (
            thread.id.clone(),
            thread.id.clone(),
            SharedString::from(thread.title.clone()),
            cx.weak_entity(),
        );
        let restore_workspace = workspace.clone();
        h_flex()
            .id(SharedString::from(format!("archived-{}", thread.id)))
            .gap_2()
            .px_2()
            .py_1()
            .rounded_md()
            .text_sm()
            .hover(|style| style.bg(theme.accent))
            .child(div().flex_1().min_w_0().truncate().child(title.clone()))
            .child(
                Button::new(SharedString::from(format!("restore-{restore_id}")))
                    .ghost()
                    .xsmall()
                    .label(sidebar_text(cx).restore)
                    .on_click(move |_, _, cx| {
                        dispatch(
                            &restore_workspace,
                            sidebar_command::unarchive_thread(restore_id.clone()),
                            cx,
                        )
                    }),
            )
            .context_menu(move |menu, _, cx| {
                let t = t(cx);
                let st = sidebar_text(cx);
                let (restore, delete) = (
                    (menu_id.clone(), workspace.clone()),
                    (menu_id.clone(), title.clone(), workspace.clone()),
                );
                menu.item(PopupMenuItem::new(st.restore).on_click(move |_, _, cx| {
                    dispatch(
                        &restore.1,
                        sidebar_command::unarchive_thread(restore.0.clone()),
                        cx,
                    )
                }))
                .separator()
                .item(
                    PopupMenuItem::new(t.delete_ellipsis).on_click(move |_, window, cx| {
                        delete_dialog(
                            delete.0.clone(),
                            delete.1.clone(),
                            delete.2.clone(),
                            window,
                            cx,
                        )
                    }),
                )
            })
            .into_any_element()
    }
}

fn archive_skeleton(label: &'static str, cx: &App) -> Stateful<Div> {
    v_flex()
        .id("archive-loading")
        .role(Role::ProgressIndicator)
        .aria_label(label)
        .gap_1()
        .child(
            div()
                .px_2()
                .py_0p5()
                .child(look::skeleton(Line, cx).w_20().h_2p5()),
        )
        .children([0.44, 0.59, 0.37].map(|width| {
            h_flex()
                .justify_between()
                .gap_2()
                .h(px(28.))
                .px_2()
                .child(look::skeleton(Line, cx).w(relative(width)).h_3())
                .child(look::skeleton(Pill, cx).w_12().h_4().flex_none())
        }))
}

#[cfg(test)]
mod tests {
    use super::{ArchivePage, ArchivedShellSnapshot, RpcError};

    #[test]
    fn archive_only_shows_a_skeleton_before_the_first_answer() {
        let mut page = ArchivePage::default();
        assert!(page.shows_skeleton());
        page.finish(Err(RpcError::Interrupted));
        assert!(!page.shows_skeleton());
        page.finish(Ok(ArchivedShellSnapshot::default()));
        assert!(!page.shows_skeleton());
        assert!(page.snapshot.as_ref().unwrap().threads.is_empty());
        page.finish(Err(RpcError::Interrupted));
        assert!(!page.shows_skeleton());
        assert!(page.snapshot.is_some());
    }
}
