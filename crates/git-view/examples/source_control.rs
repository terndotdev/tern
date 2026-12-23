//! The Source Control settings section on a fake server's settings, without
//! a server: `cargo run -p tern-git-view --example source_control`.
//!
//! The section lists GitHub and an Enterprise host with a saved token, and
//! the fake providers' models to write commits with. With no server behind
//! it, checking the Git and GitHub CLIs fails, as on a server that cannot
//! answer, and saving a change or signing in does nothing. The card that stars
//! tern on GitHub is under the section, and says that its check failed too.

use std::rc::Rc;

use gpui_kit::component::{ActiveTheme as _, Theme};
use gpui_kit::*;
use tern_backend::Backend;
use tern_git_view::github_star::{self, StarCard};
use tern_git_view::source_control::{Host, SourceControlView};
use tern_protocol::server::{ServerProvider, ServerSettings};
use tern_ui::text;

/// The server key the fake settings come from.
const SERVER: &str = "ws://127.0.0.1:3773";

/// The fake server's settings and providers, which the section reads.
struct FakeServer {
    backend: Backend,
    settings: ServerSettings,
    providers: Vec<ServerProvider>,
}

impl Global for FakeServer {}

/// The section's way to the fake server.
struct FakeHost;

impl Host for FakeHost {
    fn backend(&self, cx: &App) -> Option<(String, Backend)> {
        let server = cx.try_global::<FakeServer>()?;
        Some((SERVER.to_owned(), server.backend.clone()))
    }

    fn settings<'a>(&self, cx: &'a App) -> Option<&'a ServerSettings> {
        Some(&cx.try_global::<FakeServer>()?.settings)
    }

    fn providers<'a>(&self, cx: &'a App) -> Option<&'a [ServerProvider]> {
        Some(&cx.try_global::<FakeServer>()?.providers)
    }

    fn observe(&self, cx: &mut Context<SourceControlView>) -> Vec<Subscription> {
        vec![cx.observe_global::<FakeServer>(|_, cx| cx.notify())]
    }
}

/// The window's content: the section, as wide as the settings page shows it.
struct Example {
    section: Entity<SourceControlView>,
    star: Entity<StarCard>,
    scroll: ScrollHandle,
}

impl Render for Example {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("example")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .p_6()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(
                div()
                    .w(px(640.))
                    .child(self.section.clone())
                    .child(self.star.clone()),
            )
    }
}

fn main() {
    gpui_kit::application()
        .with_assets(tern_ui::assets::AppAssets)
        .run(|cx| {
            gpui_kit::init(cx);
            cx.set_global(text::SystemLocale(text::system_locale()));
            cx.set_global(text::ChosenLocale(None));
            cx.set_global(FakeServer {
                backend: Backend::unconnected(),
                settings: tern_git::testing::source_control_settings(),
                providers: tern_git::testing::writer_providers(),
            });
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(720.), px(1060.)),
                    cx,
                ))),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                tern_ui::theme::install(cx);
                Theme::sync_system_appearance(Some(window), cx);
                cx.new(|cx| Example {
                    section: cx.new(|cx| SourceControlView::new(Rc::new(FakeHost), window, cx)),
                    star: cx.new(|cx| {
                        let host = github_star::Host {
                            local_backend: |cx| FakeHost.backend(cx).map(|(_, backend)| backend),
                            on_local_server: |_| true,
                        };
                        StarCard::new(host, cx)
                    }),
                    scroll: ScrollHandle::new(),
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
