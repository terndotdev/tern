//! The archive: a page in place of the conversation that lists the archived
//! threads, to restore or delete them. The app gives it what it shows and does
//! what it asks for ([`Asks`]).

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenuItem};
use gpui_kit::component::*;
use gpui_kit::*;
use tern_protocol::ids::ThreadId;
use tern_sidebar::archive::{ArchivedProject, ArchivedThread, ShownArchive};
use tern_ui::Sends;
use tern_ui::look::{self, SkeletonShape::Line, SkeletonShape::Pill};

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

/// To take this thread out of the archive.
pub struct Restore(pub ThreadId);

/// To delete this thread, once the user is sure.
pub struct Delete {
    pub thread: ThreadId,
    pub title: String,
}

/// To read the archive again.
pub struct Retry;

/// To go back to the view the page replaced.
pub struct Close;

/// What the page asks of the app.
pub struct Asks {
    restore: Sends<Restore>,
    delete: Sends<Delete>,
    retry: Sends<Retry>,
    close: Sends<Close>,
}

impl Asks {
    pub fn new(
        restore: Sends<Restore>,
        delete: Sends<Delete>,
        retry: Sends<Retry>,
        close: Sends<Close>,
    ) -> Self {
        Self {
            restore,
            delete,
            retry,
            close,
        }
    }
}

/// The archive page, which shows in place of the conversation.
pub struct ArchivePage {
    shown: ShownArchive,
    asks: Asks,
    /// Holds focus on the page, so Esc reaches it.
    focus: FocusHandle,
}

impl ArchivePage {
    pub fn new(shown: ShownArchive, asks: Asks, cx: &mut Context<Self>) -> Self {
        Self {
            shown,
            asks,
            focus: cx.focus_handle(),
        }
    }

    pub fn show(&mut self, shown: ShownArchive, cx: &mut Context<Self>) {
        self.shown = shown;
        cx.notify();
    }

    fn render_project(&self, project: &ArchivedProject, cx: &App) -> AnyElement {
        let ArchivedProject { title, threads } = project;
        let title = div()
            .px_2()
            .text_xs()
            .text_color(cx.theme().muted_foreground)
            .child(title.clone());
        let rows = threads.iter().map(|thread| self.render_row(thread, cx));
        v_flex()
            .gap_1()
            .child(title)
            .children(rows)
            .into_any_element()
    }

    fn render_row(&self, thread: &ArchivedThread, cx: &App) -> AnyElement {
        let ArchivedThread { id, title } = thread;
        let (restores, menu_restores, deletes) = (
            self.asks.restore.clone(),
            self.asks.restore.clone(),
            self.asks.delete.clone(),
        );
        let (restored, in_menu) = (id.clone(), thread.clone());
        h_flex()
            .id(SharedString::from(format!("archived-{id}")))
            .debug_selector(|| format!("archived-{id}"))
            .gap_2()
            .px_2()
            .py_1()
            .rounded_md()
            .text_sm()
            .hover(|style| style.bg(cx.theme().accent))
            .child(div().flex_1().min_w_0().truncate().child(title.clone()))
            .child(
                Button::new(SharedString::from(format!("restore-{id}")))
                    .ghost()
                    .xsmall()
                    .label(t(cx).restore)
                    .on_click(move |_, _, cx| restores.send(Restore(restored.clone()), cx)),
            )
            .context_menu(move |menu, _, cx| {
                let t = t(cx);
                let (restores, deletes) = (menu_restores.clone(), deletes.clone());
                let (restored, deleted) = (in_menu.id.clone(), in_menu.clone());
                menu.item(
                    PopupMenuItem::new(t.restore)
                        .on_click(move |_, _, cx| restores.send(Restore(restored.clone()), cx)),
                )
                .separator()
                .item(
                    PopupMenuItem::new(t.delete_ellipsis).on_click(move |_, _, cx| {
                        let ArchivedThread { id: thread, title } = deleted.clone();
                        deletes.send(Delete { thread, title }, cx);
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
        let ShownArchive {
            projects,
            error,
            reads,
        } = &self.shown;
        let (theme, t) = (cx.theme(), t(cx));
        let note = match projects {
            None if error.is_none() => {
                Some(archive_skeleton(t.loading_archive, cx).into_any_element())
            }
            Some(projects) if projects.is_empty() => {
                let nothing = div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(t.no_archived_threads);
                Some(nothing.into_any_element())
            }
            None | Some(_) => None,
        };
        let projects = projects.iter().flat_map(|projects| projects.iter());
        let groups: Vec<_> = projects
            .map(|project| self.render_project(project, cx))
            .collect();
        let error = error.as_ref().map(|error| {
            let retry = self.asks.retry.clone();
            h_flex()
                .gap_2()
                .text_sm()
                .child(div().flex_1().min_w_0().child(error.clone()))
                .child(
                    Button::new("archive-retry")
                        .ghost()
                        .xsmall()
                        .label(t.retry_archive)
                        .loading(*reads)
                        .on_click(move |_, _, cx| retry.send(Retry, cx)),
                )
        });
        let close = self.asks.close.clone();
        v_flex()
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .on_action(move |_: &CloseArchive, _, cx| close.send(Close, cx))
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
