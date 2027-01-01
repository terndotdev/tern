//! The archive on a fake server's archived threads, without a server:
//! `cargo run -p tern-sidebar-view --example archive`.
//!
//! The page lists three archived threads of one project and two of another,
//! and leaves out a subagent as the app does. Restoring a thread, or deleting
//! it from its menu once the question is answered, takes it off the fake
//! server's archive. Esc, which goes back in the app, does nothing here.

use std::sync::Arc;

use gpui_kit::component::{ActiveTheme as _, Theme};
use gpui_kit::*;
use jiff::Timestamp;
use tern_protocol::ids::ThreadId;
use tern_protocol::shell::{ArchivedShellSnapshot, ProjectShell};
use tern_sidebar::archive::{self, ShownArchive};
use tern_sidebar_view::archive::{ArchivePage, Asks, Close, Delete, Restore, Retry};
use tern_sidebar_view::dialogs;
use tern_ui::{Sends, text};

/// The window's content: the page, as the workspace shows it beside the
/// sidebar.
struct Example {
    projects: Vec<ProjectShell>,
    archived: ArchivedShellSnapshot,
    page: Entity<ArchivePage>,
}

impl Example {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let now = Timestamp::now();
        let projects = tern_sidebar::testing::shell(now).projects;
        let archived = tern_sidebar::testing::archived(now);
        let shown = shown(&projects, &archived);
        let asks = Asks::new(
            Self::sending(
                |this, Restore(thread), _, cx| this.remove(&thread, cx),
                window,
                cx,
            ),
            Self::sending(
                |_, Delete { thread, title }, window, cx| {
                    let example = cx.weak_entity();
                    dialogs::delete_thread(title.into(), window, cx, move |cx| {
                        // The window can have closed meanwhile.
                        let _ = example.update(cx, |this, cx| this.remove(&thread, cx));
                    });
                },
                window,
                cx,
            ),
            Self::sending(|_, Retry, _, _| {}, window, cx),
            Self::sending(|_, Close, _, _| {}, window, cx),
        );
        Self {
            projects,
            archived,
            page: cx.new(|cx| ArchivePage::new(shown, asks, cx)),
        }
    }

    fn sending<T: 'static>(
        take: fn(&mut Self, T, &mut Window, &mut Context<Self>),
        window: &Window,
        cx: &Context<Self>,
    ) -> Sends<T> {
        Sends::new(
            cx.weak_entity(),
            window.window_handle(),
            |asked| asked,
            take,
        )
    }

    /// Takes `thread` off the archive, which the page is given anew as it is once the app
    /// has read it again.
    fn remove(&mut self, thread: &ThreadId, cx: &mut Context<Self>) {
        self.archived.threads.retain(|row| row.id != *thread);
        let shown = shown(&self.projects, &self.archived);
        self.page.update(cx, |page, cx| page.show(shown, cx));
    }
}

fn shown(projects: &[ProjectShell], archived: &ArchivedShellSnapshot) -> ShownArchive {
    ShownArchive {
        projects: Some(Arc::new(archive::projects(archived, projects))),
        error: None,
        reads: false,
    }
}

impl Render for Example {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(self.page.clone())
    }
}

fn main() {
    gpui_kit::application()
        .with_assets(tern_ui::assets::AppAssets)
        .run(|cx| {
            gpui_kit::init(cx);
            cx.set_global(text::SystemLocale(text::system_locale()));
            cx.set_global(text::ChosenLocale(None));
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(900.), px(640.)),
                    cx,
                ))),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                tern_ui::theme::install(cx);
                Theme::sync_system_appearance(Some(window), cx);
                let example = cx.new(|cx| Example::new(window, cx));
                let page = example.read(cx).page.clone();
                page.focus_handle(cx).focus(window, cx);
                example
            })
            .unwrap_or_else(|error| {
                eprintln!(
                    "Could not open the example window. Check your display and try again. {error}"
                );
                std::process::exit(1);
            });
            cx.activate(true);
        });
}
