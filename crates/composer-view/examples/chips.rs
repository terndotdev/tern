//! The composer's chips in a text field, with no server:
//! `cargo run -p tern-composer-view --example chips`. The text holds a file
//! mention, an image with its preview, an image still being read, and a
//! file with its size, as the composer shows them.

#![warn(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::HashMap;
use std::io::Cursor;
use std::rc::Rc;

use gpui_kit::component::input::{Textarea, TextareaState};
use gpui_kit::component::{ActiveTheme as _, Theme};
use gpui_kit::*;
use tern_composer::attachments::format_size;
use tern_composer::composer_attachments::Kind;
use tern_composer::composer_menu::file_link;
use tern_composer_view::chips::{self, ChipView};
use tern_composer_view::intake;
use tern_ui::text;

/// The window's content: a text field with the chips.
struct Example {
    field: Entity<TextareaState>,
    chips: Rc<HashMap<String, ChipView>>,
}

impl Example {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let locale = text::locale(cx);
        let content = format!(
            "Look at {} and ![shot.png](tern-context://v1/image/image_1), \
             then ![slow.png](tern-context://v1/image/image_2) and \
             [notes.md](tern-context://v1/file/file_3).",
            file_link("src/main.rs"),
        );
        let field = cx.new(|cx| {
            let mut field = TextareaState::new(window, cx).auto_grow(2, 10);
            field.set_value(chips::with_mention_chips(content), window, cx);
            field
        });
        let chip = |name: &str, kind, size: Option<u64>, preview, preparing| ChipView {
            name: name.to_owned().into(),
            size: size.map(|bytes| format_size(bytes, locale).into()),
            preview,
            kind,
            preparing,
        };
        let chips = HashMap::from([
            (
                "image_1".to_owned(),
                chip("shot.png", Kind::Image, Some(2_048), sample(), false),
            ),
            (
                "image_2".to_owned(),
                chip("slow.png", Kind::Image, None, None, true),
            ),
            (
                "file_3".to_owned(),
                chip("notes.md", Kind::File, Some(12_800), None, false),
            ),
        ]);
        Self {
            field,
            chips: Rc::new(chips),
        }
    }
}

/// A small gradient, as a pasted image's preview.
fn sample() -> Option<intake::Preview> {
    let image =
        image::RgbImage::from_fn(32, 32, |x, y| image::Rgb([x as u8 * 8, y as u8 * 8, 160]));
    let mut png = Vec::new();
    image
        .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
        .ok()?;
    intake::preview(&png)
}

impl Render for Example {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shown = self.chips.clone();
        div()
            .size_full()
            .p_4()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(Textarea::new(&self.field).token(move |token, window, cx| {
                if tern_protocol::context_links::contains(token.token().text()) {
                    chips::attachment_chip(token, shown.get(token.token().id().as_ref()), cx)
                        .into_any_element()
                } else {
                    chips::mention_chip(token, window, cx).into_any_element()
                }
            }))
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
                    size(px(560.), px(240.)),
                    cx,
                ))),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                tern_ui::theme::install(cx);
                Theme::sync_system_appearance(Some(window), cx);
                cx.new(|cx| Example::new(window, cx))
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
