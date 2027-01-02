//! The settings page's New threads section on a fake server, without a
//! server: `cargo run -p tern-providers-view --example new_thread_defaults`.
//!
//! The left column shows the server's defaults: Claude Opus with high
//! effort, GPT-5.5 as the fallback, a new worktree and edits accepted on
//! their own. The right one shows a project that keeps its own model and
//! folder and takes the rest from the server. With no server behind them,
//! picking a value says the default was not saved, as on a server that
//! cannot answer.

use std::rc::Rc;

use gpui_kit::component::{ActiveTheme as _, Theme, h_flex};
use gpui_kit::*;
use tern_backend::Backend;
use tern_protocol::server::ServerConfig;
use tern_protocol::shell::ProjectShell;
use tern_providers::models::{self, ModelChoice};
use tern_providers::testing;
use tern_providers_view::content::Content;
use tern_providers_view::new_thread_defaults::{ActiveServer, Host, NewThreadsView, Project};
use tern_ui::text;

/// The server the fake settings come from.
const SERVER: &str = "ws://127.0.0.1:3773";

/// The fake server's settings, models and project, which the section reads.
struct FakeServer {
    backend: Backend,
    config: ServerConfig,
    models: Vec<ModelChoice>,
    project: ProjectShell,
}

impl Global for FakeServer {}

/// The section's way to the fake server.
struct FakeHost;

impl Host for FakeHost {
    fn server<'a>(&self, cx: &'a App) -> Option<ActiveServer<'a>> {
        let server = cx.try_global::<FakeServer>()?;
        Some(ActiveServer {
            origin: SERVER,
            label: "127.0.0.1:3773",
            config: &server.config,
            models: &server.models,
        })
    }

    fn project<'a>(&self, project: &Project, cx: &'a App) -> Option<&'a ProjectShell> {
        let server = cx.try_global::<FakeServer>()?;
        (project.server == SERVER && project.id == server.project.id).then_some(&server.project)
    }

    fn backend(&self, cx: &App) -> Option<(String, Backend)> {
        let server = cx.try_global::<FakeServer>()?;
        Some((SERVER.to_owned(), server.backend.clone()))
    }

    fn observe(&self, cx: &mut Context<NewThreadsView>) -> Vec<Subscription> {
        vec![cx.observe_global::<FakeServer>(|this, cx| this.sync_server(cx))]
    }
}

/// The window's content: the server's section and the project's, each as
/// wide as the settings page shows it.
struct Example {
    server: Entity<NewThreadsView>,
    project: Entity<NewThreadsView>,
}

impl Render for Example {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .size_full()
            .items_start()
            .gap_8()
            .p_6()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(div().w(px(640.)).child(self.server.clone()))
            .child(div().w(px(640.)).child(self.project.clone()))
    }
}

fn main() {
    gpui_kit::application()
        .with_assets(tern_ui::assets::AppAssets)
        .run(|cx| {
            gpui_kit::init(cx);
            cx.set_global(text::SystemLocale(text::system_locale()));
            cx.set_global(text::ChosenLocale(None));
            let config = testing::new_thread_config();
            let project = testing::new_thread_project();
            let shown = Project {
                server: SERVER.to_owned(),
                id: project.id.clone(),
            };
            cx.set_global(FakeServer {
                backend: Backend::unconnected(),
                models: models::choices(&config),
                config,
                project,
            });
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(1400.), px(640.)),
                    cx,
                ))),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                tern_ui::theme::install(cx);
                Theme::sync_system_appearance(Some(window), cx);
                let content = cx.new(|_| Content::default());
                cx.new(|cx| Example {
                    server: cx.new(|cx| NewThreadsView::new(Rc::new(FakeHost), &content, cx)),
                    project: cx.new(|cx| {
                        let mut view = NewThreadsView::new(Rc::new(FakeHost), &content, cx);
                        view.set_project(Some(shown), cx);
                        view
                    }),
                })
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
