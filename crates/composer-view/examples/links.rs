//! Web links in a text field, as the composer draws them, with no server:
//! `cargo run -p tern-composer-view --example links`. Type or paste an
//! address and it turns into a link; ⌘-click one to open it in the browser,
//! and click or drag anywhere to edit as usual.

#![warn(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use gpui_kit::component::input::{Textarea, TextareaState};
use gpui_kit::component::{ActiveTheme as _, Theme};
use gpui_kit::*;
use tern_composer_view::links;
use tern_ui::text;

/// The window's content: a text field whose links open on ⌘-click.
struct Example {
    field: Entity<TextareaState>,
}

impl Example {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let content = "Compare https://github.com/terndotdev/tern/issues/431 with \
                       the docs (https://example.com/docs/composer).\n\
                       링크는 https://example.com/경로에서 봤어요.";
        let field = cx.new(|cx| {
            let mut field = TextareaState::new(window, cx).auto_grow(2, 10);
            field.set_value(content, window, cx);
            field
        });
        // Each edit redraws the window, which marks the links anew.
        cx.subscribe(
            &field,
            |_, _, _: &gpui_kit::component::input::InputEvent, cx| cx.notify(),
        )
        .detach();
        Self { field }
    }
}

impl Render for Example {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let link = cx.theme().link;
        self.field.update(cx, |field, cx| {
            let decorations = links::decorations(&field.value(), link);
            field.set_decorations(decorations, cx);
        });
        let field = self.field.clone();
        div()
            .size_full()
            .p_4()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(
                div()
                    .capture_any_mouse_down(move |event, window, cx| {
                        if event.button != MouseButton::Left || !event.modifiers.secondary(cx) {
                            return;
                        }
                        if let Some(href) = links::link_under(field.read(cx), event.position) {
                            window.prevent_default();
                            cx.stop_propagation();
                            cx.open_url(&href);
                        }
                    })
                    .child(Textarea::new(&self.field)),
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
