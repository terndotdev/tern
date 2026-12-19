//! The Sidebar settings section's rows, on settings kept in memory:
//! `cargo run -p tern-sidebar-view --example settings`. Each change shows at
//! once, as the settings page shows it.

use gpui_kit::component::{ActiveTheme as _, Theme, v_flex};
use gpui_kit::*;
use tern_sidebar_view::prefs::Prefs;
use tern_sidebar_view::settings::{self, Item};
use tern_ui::text;

/// The window's content: the rows, as wide as the settings page shows them.
struct Example {
    scroll: ScrollHandle,
    _changes: Subscription,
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
                v_flex()
                    .w(px(640.))
                    .children(Item::all().map(|item| settings::row(item, cx))),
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
            cx.set_global(Prefs {
                sidebar: Default::default(),
                save_sidebar: |sidebar, cx| {
                    cx.update_global::<Prefs, _>(|prefs, _| prefs.sidebar = sidebar)
                },
            });
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(720.), px(960.)),
                    cx,
                ))),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                tern_ui::theme::install(cx);
                Theme::sync_system_appearance(Some(window), cx);
                cx.new(|cx| Example {
                    scroll: ScrollHandle::new(),
                    _changes: cx.observe_global::<Prefs>(|_, cx| cx.notify()),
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
