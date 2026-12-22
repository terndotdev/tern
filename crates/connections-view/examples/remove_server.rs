//! The question before tern forgets a server, without a saved one:
//! `cargo run -p tern-connections-view --example remove_server`.
//!
//! The line under the button says whether the user chose to remove it. The
//! example only asks: it removes nothing from tern's saved servers.

use gpui_kit::component::button::Button;
use gpui_kit::component::*;
use gpui_kit::*;
use tern_connections_view::connect;
use tern_ui::text;

/// The window's content: the button that asks, and the last answer.
struct Example {
    answer: SharedString,
}

impl Render for Example {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let example = cx.weak_entity();
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_4()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(
                Button::new("remove-server")
                    .label("Remove server…")
                    .on_click(move |_, window, cx| {
                        let example = example.clone();
                        connect::ask_remove_server("studio".into(), window, cx, move |cx| {
                            // The example outlives its dialogs.
                            let _ = example.update(cx, |this, cx| {
                                this.answer = "Chose to remove “studio”.".into();
                                cx.notify();
                            });
                        });
                    }),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(self.answer.clone()),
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
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(720.), px(440.)),
                    cx,
                ))),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                tern_ui::theme::install(cx);
                Theme::sync_system_appearance(Some(window), cx);
                cx.new(|_| Example {
                    answer: "Not asked yet.".into(),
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
