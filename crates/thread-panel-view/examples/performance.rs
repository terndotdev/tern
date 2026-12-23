//! The Performance settings section with no server on screen:
//! `cargo run -p tern-thread-panel-view --example performance`.
//!
//! The first row is what this example itself uses, read again every two
//! seconds. Under it the section says to connect to a server to see its use.
//! Pass `--light` or `--dark` to choose the theme.

use gpui_kit::component::{ActiveTheme as _, Theme, ThemeMode};
use gpui_kit::*;
use tern_thread_panel_view::performance::PerformanceView;
use tern_ui::text;

/// The window's content: the section, as wide as the settings page shows it.
struct Example {
    section: Entity<PerformanceView>,
}

impl Render for Example {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.section.update(cx, |view, cx| view.follow(true, cx));
        div()
            .size_full()
            .p_6()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(div().w(px(640.)).child(self.section.clone()))
    }
}

fn main() {
    let mode = match std::env::args().nth(1).as_deref() {
        Some("--light") => Some(ThemeMode::Light),
        Some("--dark") => Some(ThemeMode::Dark),
        _ => None,
    };
    gpui_kit::application()
        .with_assets(tern_ui::assets::AppAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            cx.set_global(text::SystemLocale(text::system_locale()));
            cx.set_global(text::ChosenLocale(None));
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(720.), px(240.)),
                    cx,
                ))),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                tern_ui::theme::install(cx);
                if let Some(mode) = mode {
                    Theme::change(mode, Some(window), cx);
                } else {
                    Theme::sync_system_appearance(Some(window), cx);
                }
                cx.new(|cx| Example {
                    section: cx.new(|_| PerformanceView::default()),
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
