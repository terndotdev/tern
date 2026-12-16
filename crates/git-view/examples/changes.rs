//! The Changes tab on a thread's recorded changes, without a server:
//! `cargo run -p tern-git-view --example changes`. The patches were
//! recorded in a scratch repository, and opening or copying a file does
//! nothing.

#![warn(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use gpui_kit::component::{ActiveTheme as _, Theme};
use gpui_kit::*;
use tern_git_view::changes_panel::{ChangesEvent, ChangesPanel};
use tern_protocol::ids::ThreadId;
use tern_ui::text;

/// The window's content: the tab, and the server it would ask for the
/// changes, played by the recorded patches.
struct Example {
    panel: Entity<ChangesPanel>,
    _events: Subscription,
}

impl Example {
    fn new(cx: &mut Context<Self>) -> Self {
        let panel = cx.new(ChangesPanel::new);
        let events = cx.subscribe(&panel, |_, panel, event: &ChangesEvent, cx| {
            if let ChangesEvent::Load(thread, range) = event {
                let result = tern_git::testing::turn_diff(*range)
                    .ok_or_else(|| "nothing was recorded for these turns".to_owned());
                panel.update(cx, |panel, cx| panel.receive(thread, *range, result, cx));
            }
        });
        panel.update(cx, |panel, cx| {
            let thread = Some(ThreadId("example".into()));
            panel.set_turns(thread, tern_git::testing::turns(), cx);
        });
        Self {
            panel,
            _events: events,
        }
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
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(560.), px(720.)),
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
