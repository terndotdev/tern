//! The composer's chips in a text field, with no server:
//! `cargo run -p tern-composer-view --example chips`. The text holds a file
//! mention, an image with its preview, an image still being read, and a
//! file with its size, drawn by `chips::token_renderer` as the composer
//! draws them.

use gpui_kit::component::input::{Textarea, TextareaState};
use gpui_kit::component::{ActiveTheme as _, Theme};
use gpui_kit::*;
use tern_composer::composer_attachments::ComposerAttachments;
use tern_composer_view::chips;
use tern_composer_view::intake::Preview;
use tern_composer_view::testing;
use tern_ui::text;

/// The window's content: a text field with the chips.
struct Example {
    field: Entity<TextareaState>,
    attachments: ComposerAttachments<Preview>,
}

impl Example {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (attachments, content) = testing::chipped();
        let field = cx.new(|cx| {
            let mut field = TextareaState::new(window, cx).auto_grow(2, 10);
            field.set_value(chips::with_mention_chips(content), window, cx);
            field
        });
        Self { field, attachments }
    }
}

impl Render for Example {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let locale = text::locale(cx);
        div()
            .size_full()
            .p_4()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(
                Textarea::new(&self.field).token(chips::token_renderer(&self.attachments, locale)),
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
