//! The keyboard shortcuts settings section on a handful of commands, with no
//! settings file: `cargo run -p tern-shortcuts-view --example shortcuts`.
//!
//! The commands come from each of the app's groups, and Command Palette is
//! moved to ⇧⌘P. Recording, replacing and resetting shortcuts work and last
//! until the example quits; nothing is bound, so the keys only show in the
//! list.

use std::rc::Rc;

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::*;
use tern_shortcuts_view::testing::{self, FakeHost};
use tern_shortcuts_view::{RecordingAsk, ShortcutsView};
use tern_ui::text;

/// The window's content: the section, as wide as the settings page shows it.
struct Example {
    focus: FocusHandle,
    section: Entity<ShortcutsView>,
    scroll: ScrollHandle,
}

impl Render for Example {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("example")
            .track_focus(&self.focus)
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
            FakeHost::install(testing::overrides(), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(720.), px(800.)),
                    cx,
                ))),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                cx.new(|cx| {
                    let focus = cx.focus_handle();
                    let section = cx
                        .new(|cx| ShortcutsView::new(Rc::new(FakeHost), focus.clone(), window, cx));
                    // What the user asks for is open, as no settings page says so here.
                    cx.subscribe(&section, |_: &mut Example, section, ask, cx| {
                        let open = match *ask {
                            RecordingAsk::Open(work) => Some(work),
                            RecordingAsk::Close(_) => None,
                        };
                        section.update(cx, |section, cx| section.follow(open, cx));
                    })
                    .detach();
                    Example {
                        focus,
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
