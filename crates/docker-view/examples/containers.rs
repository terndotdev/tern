//! The Docker tab on recorded containers, without Docker:
//! `cargo run -p tern-docker-view --example containers`. The containers
//! were recorded with `docker inspect`, and their actions and logs reach no
//! CLI.

#![warn(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use gpui_kit::component::{ActiveTheme as _, Theme};
use gpui_kit::*;
use tern_docker_view::docker_panel::DockerPanel;
use tern_docker_view::prefs::Prefs;
use tern_ui::text;

/// The window's content: the tab on a fake runtime, with the recorded
/// compose project's folder as the thread's.
struct Example {
    panel: Entity<DockerPanel>,
}

impl Example {
    fn new(cx: &mut Context<Self>) -> Self {
        let panel = cx.new(|cx| {
            let mut panel = DockerPanel::on(None, tern_docker::testing::runtime(), cx);
            panel.set_folders(vec!["/scratch".into()], cx);
            panel
        });
        Self { panel }
    }
}

impl Render for Example {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(self.panel.clone())
    }
}

fn main() {
    gpui_kit::application()
        .with_assets(tern_ui::assets::AppAssets)
        .run(|cx| {
            gpui_kit::init(cx);
            cx.set_global(text::SystemLocale(text::system_locale()));
            cx.set_global(text::ChosenLocale(None));
            cx.set_global(Prefs {
                docker_cli: None,
                save_docker_cli: |_, _| {},
            });
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(480.), px(640.)),
                    cx,
                ))),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                tern_ui::theme::install(cx);
                Theme::sync_system_appearance(Some(window), cx);
                cx.new(Example::new)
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
