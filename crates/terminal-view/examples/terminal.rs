//! A terminal's screen on a fake shell, without a server:
//! `cargo run -p tern-terminal-view --example terminal`. It shows the
//! shell's history in color; what is typed reaches no server.

#![warn(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use gpui_kit::component::Theme;
use gpui_kit::*;
use tern_backend::Backend;
use tern_protocol::ids::ThreadId;
use tern_protocol::terminal::AttachEvent;
use tern_terminal_view::TerminalView;
use tern_ui::text;

fn main() {
    gpui_kit::application()
        .with_assets(tern_ui::assets::AppAssets)
        .run(|cx| {
            gpui_kit::init(cx);
            cx.set_global(text::SystemLocale(text::system_locale()));
            cx.set_global(text::ChosenLocale(None));
            tern_terminal_view::terminal_view::init(cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(720.), px(420.)),
                    cx,
                ))),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                tern_ui::theme::install(cx);
                Theme::sync_system_appearance(Some(window), cx);
                let thread = ThreadId("example".into());
                let view = cx.new(|cx| {
                    let mut view = TerminalView::new(
                        thread.clone(),
                        "term-1".into(),
                        "/tmp/project".into(),
                        None,
                        Backend::unconnected(),
                        cx,
                    );
                    let snapshot = tern_terminal::testing::snapshot(thread, "term-1");
                    view.receive(AttachEvent::Snapshot { snapshot }, cx);
                    view
                });
                view.update(cx, |view, cx| view.focus(window, cx));
                view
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
