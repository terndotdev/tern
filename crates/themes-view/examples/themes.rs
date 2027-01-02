//! The Color themes settings section on a library kept in memory, with no
//! settings file: `cargo run -p tern-themes-view --example themes`.
//!
//! The library holds Harbor, dark with a light variant and chosen for dark,
//! and Night, dark only. Choosing, importing, editing and deleting themes
//! work and last until the example quits, and the window follows the
//! system's appearance.

use std::rc::Rc;

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::*;
use tern_themes_view::testing::{self, FakeHost};
use tern_themes_view::{ThemeAsk, ThemesView};
use tern_ui::text;

/// The window's content: the section, as wide as the settings page shows it.
struct Example {
    section: Entity<ThemesView>,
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
            .child(div().w(px(640.)).child(self.section.clone()))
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
                    size(px(720.), px(800.)),
                    cx,
                ))),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                FakeHost::install(testing::library(), cx);
                // Follows the system when it turns light or dark.
                window
                    .observe_window_appearance(|_, cx| FakeHost::refresh(cx))
                    .detach();
                cx.new(|cx| {
                    let section = cx.new(|cx| ThemesView::new(Rc::new(FakeHost), cx));
                    // What the user asks for is open, as no settings page says so here.
                    cx.subscribe(&section, |_: &mut Example, section, ask, cx| {
                        let open = match *ask {
                            ThemeAsk::Open(work) => Some(work),
                            ThemeAsk::Close(_) => None,
                        };
                        section.update(cx, |section, cx| section.follow(open, cx));
                    })
                    .detach();
                    Example {
                        section,
                        scroll: ScrollHandle::new(),
                    }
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
