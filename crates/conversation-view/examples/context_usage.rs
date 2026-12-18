//! The thread panel's context section on a fake usage, without a server:
//! `cargo run -p tern-conversation-view --example context_usage`.
//!
//! The section shows a window a little under half full, what fills it,
//! where the provider compacts it and when its prompt cache runs out. With
//! `--full`, the window is nearly full and the bar turns to a warning.

use gpui_kit::component::{ActiveTheme as _, Theme};
use gpui_kit::*;
use tern_conversation::testing;
use tern_conversation_view::context_usage;
use tern_ui::text;

/// The window's content: the section in a card as wide as the thread
/// panel's, with the summary its heading carries above.
struct Example {
    full: bool,
}

impl Render for Example {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut usage = testing::context_usage(jiff::Timestamp::now());
        if self.full {
            usage.used = 190_000;
        }
        let (body, summary) = context_usage::section(&usage, cx);
        let theme = cx.theme();
        div()
            .size_full()
            .p_4()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(
                div()
                    .w(px(300.))
                    .p(px(6.))
                    .border_1()
                    .border_color(theme.border)
                    .rounded_lg()
                    .bg(theme.popover)
                    .child(
                        div()
                            .px(px(10.))
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(summary),
                    )
                    .child(body),
            )
    }
}

fn main() {
    let full = std::env::args().any(|arg| arg == "--full");
    gpui_kit::application()
        .with_assets(tern_ui::assets::AppAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            cx.set_global(text::SystemLocale(text::system_locale()));
            cx.set_global(text::ChosenLocale(None));
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(360.), px(300.)),
                    cx,
                ))),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                tern_ui::theme::install(cx);
                Theme::sync_system_appearance(Some(window), cx);
                cx.new(|_| Example { full })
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
