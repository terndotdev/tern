//! The archive: a page in place of the conversation that lists the archived
//! threads, to restore or delete them. The workspace shows it and puts its
//! functions in a [`Host`].

use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenuItem};
use gpui_kit::component::*;
use gpui_kit::*;
use tern_core::RpcError;
use tern_protocol::ids::ThreadId;
use tern_protocol::shell::{ArchivedShellSnapshot, ProjectShell, ThreadShell};
use tern_sidebar::archive;
use tern_ui::look::{self, SkeletonShape::Line, SkeletonShape::Pill};
use tokio::sync::oneshot;

use crate::text::t;

/// The page's key context, where Esc goes back.
pub const CONTEXT: &str = "ArchivePage";

gpui_kit::actions!(
    tern,
    [
        /// Leaves the archive for the view it replaced.
        CloseArchive
    ]
);

/// What reading the archive answers: the archived threads, or why the read
/// failed. The sender dropped means the connection went away.
pub type Answer = oneshot::Receiver<Result<ArchivedShellSnapshot, RpcError>>;

/// What the page reads from the app and asks of it: the projects, the
/// archived threads, restoring or deleting one, and going back.
pub trait Host {
    /// The active server's projects, in the order the page groups them.
    fn projects<'a>(&self, cx: &'a App) -> &'a [ProjectShell];
    /// Asks the active server for its archived threads, `None` when there
    /// is no server to ask.
    fn read(&self, cx: &App) -> Option<Answer>;
    /// Takes `thread` out of the archive.
    fn restore(&self, thread: ThreadId, cx: &mut App);
    /// Asks whether to delete `thread`, titled `title`, and deletes it.
    fn delete(&self, thread: ThreadId, title: SharedString, window: &mut Window, cx: &mut App);
    /// Goes back to the view the page replaced.
    fn close(&self, window: &mut Window, cx: &mut App);
}

/// The archived threads as last read, or why the read failed.
#[derive(Default)]
struct Archived {
    snapshot: Option<ArchivedShellSnapshot>,
    error: Option<String>,
}

impl Archived {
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

/// The archive page, which shows in place of the conversation.
pub struct ArchivePage {
    /// What the page reads from the app.
    app: Rc<dyn Host>,
    /// Holds focus on the page, so Esc reaches it.
    focus: FocusHandle,
    archived: Archived,
    read: Option<Task<()>>,
}

impl ArchivePage {
    /// A page that has yet to read the archive: [`Self::read`] starts it.
    pub fn new(app: Rc<dyn Host>, cx: &mut Context<Self>) -> Self {
        Self {
            app,
            focus: cx.focus_handle(),
            archived: Archived::default(),
            read: None,
        }
    }

    /// Reads the archive from `answer`, keeping the last snapshot in place.
    /// The app passes its own while it is busy, where asking it through
    /// the [`Host`] would reach into it.
    pub fn read(&mut self, answer: Option<Answer>, cx: &mut Context<Self>) {
        let Some(answer) = answer else {
            self.archived.finish(Err(RpcError::Interrupted));
            return;
        };
        // Closing the page, leaving the server, or requesting a newer
        // snapshot drops this task before it can apply an old response.
        self.read = Some(cx.spawn(async move |this, cx| {
            let result = answer.await.unwrap_or(Err(RpcError::Interrupted));
            let _ = this.update(cx, |page, cx| {
                page.archived.finish(result);
                page.read = None;
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn archived_row(&self, thread: &ThreadShell, cx: &App) -> AnyElement {
        let theme = cx.theme();
        let (restore_id, menu_id, title) = (
            thread.id.clone(),
            thread.id.clone(),
            SharedString::from(thread.title.clone()),
        );
        let (restore_app, menu_app) = (self.app.clone(), self.app.clone());
        h_flex()
            .id(SharedString::from(format!("archived-{}", thread.id)))
            .debug_selector(|| format!("archived-{}", thread.id))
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
                    .label(t(cx).restore)
                    .on_click(move |_, _, cx| restore_app.restore(restore_id.clone(), cx)),
            )
            .context_menu(move |menu, _, cx| {
                let t = t(cx);
                let (restore, delete) = (
                    (menu_id.clone(), menu_app.clone()),
                    (menu_id.clone(), title.clone(), menu_app.clone()),
                );
                menu.item(
                    PopupMenuItem::new(t.restore)
                        .on_click(move |_, _, cx| restore.1.restore(restore.0.clone(), cx)),
                )
                .separator()
                .item(
                    PopupMenuItem::new(t.delete_ellipsis).on_click(move |_, window, cx| {
                        delete
                            .2
                            .delete(delete.0.clone(), delete.1.clone(), window, cx)
                    }),
                )
            })
            .into_any_element()
    }
}

impl Focusable for ArchivePage {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for ArchivePage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let app = self.app.clone();
        let groups: Vec<AnyElement> = app
            .projects(cx)
            .iter()
            .filter_map(|project| {
                let threads = archive::threads(self.archived.snapshot.as_ref()?, &project.id);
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
        let (theme, t) = (cx.theme(), t(cx));
        let note = if self.archived.shows_skeleton() {
            Some(archive_skeleton(t.loading_archive, cx).into_any_element())
        } else if self.archived.snapshot.is_some() && groups.is_empty() {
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
        let error = self.archived.error.as_ref().map(|error| {
            h_flex()
                .gap_2()
                .text_sm()
                .child(div().flex_1().min_w_0().child(error.clone()))
                .child(
                    Button::new("archive-retry")
                        .ghost()
                        .xsmall()
                        .label(t.retry_archive)
                        .loading(self.read.is_some())
                        .on_click(cx.listener(|page, _, _, cx| {
                            let answer = page.app.read(cx);
                            page.read(answer, cx)
                        })),
                )
        });
        v_flex()
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .on_action(
                cx.listener(|page, _: &CloseArchive, window, cx| {
                    page.app.clone().close(window, cx)
                }),
            )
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
    use super::{Archived, ArchivedShellSnapshot, RpcError};

    #[test]
    fn archive_only_shows_a_skeleton_before_the_first_answer() {
        let mut archived = Archived::default();
        assert!(archived.shows_skeleton());
        archived.finish(Err(RpcError::Interrupted));
        assert!(!archived.shows_skeleton());
        archived.finish(Ok(ArchivedShellSnapshot::default()));
        assert!(!archived.shows_skeleton());
        assert!(archived.snapshot.as_ref().unwrap().threads.is_empty());
        archived.finish(Err(RpcError::Interrupted));
        assert!(!archived.shows_skeleton());
        assert!(archived.snapshot.is_some());
    }
}
