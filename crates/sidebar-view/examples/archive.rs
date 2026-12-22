//! The archive on a fake server's archived threads, without a server:
//! `cargo run -p tern-sidebar-view --example archive`.
//!
//! The page lists three archived threads of one project and two of another,
//! and leaves out a subagent as the app does. Restoring a thread, or deleting
//! it from its menu once the question is answered, takes it off the fake
//! server's archive. Esc, which goes back in the app, does nothing here.

use std::rc::Rc;

use gpui_kit::component::{ActiveTheme as _, Theme};
use gpui_kit::*;
use jiff::Timestamp;
use tern_protocol::ids::ThreadId;
use tern_protocol::shell::{ArchivedShellSnapshot, ProjectShell};
use tern_sidebar_view::archive::{Answer, ArchivePage, Host};
use tern_sidebar_view::dialogs;
use tern_ui::text;
use tokio::sync::oneshot;

/// The fake server's projects and archived threads, and the page that shows
/// them, to read again after a change.
struct FakeServer {
    projects: Vec<ProjectShell>,
    archived: ArchivedShellSnapshot,
    page: Option<WeakEntity<ArchivePage>>,
}

impl Global for FakeServer {}

impl FakeServer {
    /// Takes `thread` off the archive, and has the page read it again as
    /// the app does when the shell changes.
    fn remove(thread: &ThreadId, cx: &mut App) {
        let page = cx.update_global::<FakeServer, _>(|server, _| {
            server
                .archived
                .threads
                .retain(|archived| &archived.id != thread);
            server.page.clone()
        });
        let answer = FakeHost.read(cx);
        if let Some(page) = page.and_then(|page| page.upgrade()) {
            page.update(cx, |page, cx| page.read(answer, cx));
        }
    }
}

/// The page's way to the fake server.
struct FakeHost;

impl Host for FakeHost {
    fn projects<'a>(&self, cx: &'a App) -> &'a [ProjectShell] {
        cx.try_global::<FakeServer>()
            .map_or(&[], |server| server.projects.as_slice())
    }

    fn read(&self, cx: &App) -> Option<Answer> {
        let archived = cx.try_global::<FakeServer>()?.archived.clone();
        let (answer, receiver) = oneshot::channel();
        let _ = answer.send(Ok(archived));
        Some(receiver)
    }

    fn restore(&self, thread: ThreadId, cx: &mut App) {
        FakeServer::remove(&thread, cx);
    }

    fn delete(&self, thread: ThreadId, title: SharedString, window: &mut Window, cx: &mut App) {
        dialogs::delete_thread(title, window, cx, move |cx| {
            FakeServer::remove(&thread, cx);
        });
    }

    fn close(&self, _: &mut Window, _: &mut App) {}
}

/// The window's content: the page, as the workspace shows it beside the
/// sidebar.
struct Example {
    page: Entity<ArchivePage>,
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
            let now = Timestamp::now();
            cx.set_global(FakeServer {
                projects: tern_sidebar::testing::shell(now).projects,
                archived: tern_sidebar::testing::archived(now),
                page: None,
            });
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
                let page = cx.new(|cx| ArchivePage::new(Rc::new(FakeHost), cx));
                let answer = FakeHost.read(cx);
                page.update(cx, |page, cx| page.read(answer, cx));
                cx.global_mut::<FakeServer>().page = Some(page.downgrade());
                page.focus_handle(cx).focus(window, cx);
                cx.new(|_| Example { page })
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
