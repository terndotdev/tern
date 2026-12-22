//! The question before edits not saved go, without the app's editors:
//! `cargo run -p tern-conversation-view --example unsaved`.
//!
//! One button asks about a file, as closing its last tab does, and the other
//! about three, as quitting does. The line under them says what the user
//! chose. Enter saves, and Cancel and Esc leave everything as it was.

use gpui_kit::component::button::Button;
use gpui_kit::component::*;
use gpui_kit::*;
use tern_conversation::file_save::SaveTarget;
use tern_conversation_view::unsaved::{self, Answer};
use tern_ui::text;

/// Files with edits not saved.
const FILES: [&str; 3] = ["src/archive/sort.rs", "src/main.rs", "README.md"];

/// The window's content: the buttons that ask, and the last answer.
struct Example {
    answer: SharedString,
}

impl Example {
    /// Asks about the first `count` files.
    fn ask(
        count: usize,
        cx: &mut Context<Self>,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        let example = cx.weak_entity();
        move |_, window, cx| {
            let targets = FILES
                .iter()
                .take(count)
                .map(|path| SaveTarget {
                    server: "http://127.0.0.1:0".to_owned(),
                    cwd: "/projects/field-notes".to_owned(),
                    relative_path: (*path).to_owned(),
                })
                .collect();
            let example = example.clone();
            unsaved::ask(targets, window, cx, move |targets, answer, cx| {
                let done = match answer {
                    Answer::Save => "Saved",
                    Answer::Discard => "Discarded",
                };
                let names: Vec<&str> = targets.iter().map(SaveTarget::file_name).collect();
                let answer = format!("{done} {}.", names.join(", "));
                // The example outlives its dialogs.
                let _ = example.update(cx, |this, cx| {
                    this.answer = answer.into();
                    cx.notify();
                });
            });
        }
    }
}

impl Render for Example {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_4()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("one")
                            .label("Close one file…")
                            .on_click(Self::ask(1, cx)),
                    )
                    .child(
                        Button::new("many")
                            .label("Quit with three…")
                            .on_click(Self::ask(FILES.len(), cx)),
                    ),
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
