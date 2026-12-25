//! The Backup and migration section on a made-up computer:
//! `cargo run -p tern-backup-view --example backup`. Saving and opening ask
//! for a file, whose content does not matter, and nothing is read, written
//! or restarted.

use std::rc::Rc;

use gpui_kit::component::*;
use gpui_kit::*;
use tern_backup_view::testing::Computer;
use tern_backup_view::{BackupView, t};
use tern_ui::text;

struct Example(Entity<BackupView>);

impl Render for Example {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.0.update(cx, |view, cx| view.follow(true, cx));
        let theme = cx.theme();
        div()
            .id("example")
            .size_full()
            .overflow_y_scroll()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(
                v_flex()
                    .w(px(784.))
                    .p_8()
                    .gap_2()
                    .child(div().text_sm().font_semibold().child(t(cx).title))
                    .child(self.0.clone()),
            )
    }
}

fn main() {
    gpui_kit::application()
        .with_assets(tern_ui::assets::AppAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            cx.set_global(text::SystemLocale(text::system_locale()));
            cx.on_window_closed(|cx, _| cx.quit()).detach();
            let bounds = Bounds::centered(None, size(px(860.), px(900.)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                tern_ui::theme::install(cx);
                Theme::sync_system_appearance(Some(window), cx);
                tern_ui::surfaces::apply_backdrop(cx);
                let view = cx.new(|_| BackupView::new(Rc::new(Computer::default())));
                cx.new(|_| Example(view))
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
