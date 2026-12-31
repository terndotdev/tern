//! The composer's model picker on fake providers, without a server:
//! `cargo run -p tern-providers-view --example model_picker`.
//!
//! Click the trigger button (or press Enter/arrows/Cmd-1..9) to pick models,
//! star or unstar favorites, and toggle reasoning effort, speed, or Ultracode.
//! Pass `--google` to show two Google accounts and their badges in Favorites.
//! Add `--signed-out` to start with a now signed-out Google account selected.

use gpui_kit::component::{ActiveTheme as _, Theme, h_flex, v_flex};
use gpui_kit::*;
use tern_protocol::server::{ModelFavorite, ServerConfig};
use tern_protocol::shell::ModelSelection;
use tern_providers::model_picker::{self as logic, ModelPickerState};
use tern_providers::models::{self, ModelChoice};
use tern_providers::testing;
use tern_providers_view::model_picker::{self, Asks, ModelPicker, Pick, SetMode, SetOption, Star};
use tern_ui::{Sends, text};

struct Example {
    picker: Entity<ModelPicker>,
    shown: ModelPickerState,
}

impl Example {
    /// Lets the picker send what `take` does.
    fn sends<T: 'static>(
        take: fn(&mut Self, T, &mut Window, &mut Context<Self>),
        window: &Window,
        cx: &Context<Self>,
    ) -> Sends<T> {
        Sends::new(cx.weak_entity(), window.window_handle(), |ask| ask, take)
    }

    /// Goes on with what `change` makes of what the picker shows.
    fn change(
        &mut self,
        change: impl FnOnce(&mut ModelPickerState),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        change(&mut self.shown);
        self.give(window, cx);
    }

    /// Gives the picker what it shows, and what its keys and buttons do.
    fn give(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let asks = Asks {
            pick: Self::sends(
                |this, Pick(choice), window, cx| {
                    let picked = Some(choice.selection());
                    this.change(|shown| shown.selection = picked, window, cx);
                },
                window,
                cx,
            ),
            star: Self::sends(
                |this, Star { choice, starred }, window, cx| {
                    let (instance, slug) = (&choice.instance_id, &choice.slug);
                    let stars = logic::set_favorite(&this.shown.favorites, instance, slug, starred);
                    this.change(|shown| shown.favorites = stars.into(), window, cx);
                },
                window,
                cx,
            ),
            set_option: Self::sends(
                |this, SetOption { id, value }, window, cx| {
                    let selection = this.shown.selection.as_ref();
                    let next = selection.map(|current| models::with_option(current, &id, value));
                    this.change(|shown| shown.selection = next, window, cx);
                },
                window,
                cx,
            ),
            // It shows no runtime mode.
            set_mode: Self::sends(|_, SetMode(_), _, _| {}, window, cx),
            opened: None,
        };
        let shown = Some((self.shown.clone(), asks));
        self.picker.update(cx, |picker, cx| picker.show(shown, cx));
        cx.notify();
    }
}

impl Render for Example {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let control = self.picker.read(cx).render_control(self.picker.clone(), cx);
        v_flex()
            .size_full()
            .p_6()
            .justify_end()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(h_flex().w_full().justify_end().children(control))
    }
}

fn main() {
    gpui_kit::application()
        .with_assets(tern_ui::assets::AppAssets)
        .run(|cx| {
            gpui_kit::init(cx);
            cx.set_global(text::SystemLocale(text::system_locale()));
            cx.set_global(text::ChosenLocale(None));
            model_picker::init(cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(680.), px(520.)),
                    cx,
                ))),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                tern_ui::theme::install(cx);
                Theme::sync_system_appearance(Some(window), cx);
                let google = std::env::args().any(|arg| arg == "--google");
                let providers = if google {
                    testing::google_account_config().providers
                } else {
                    testing::model_picker_providers()
                };
                let models = models::choices(&ServerConfig {
                    providers: providers.clone(),
                    ..ServerConfig::default()
                });
                let signed_out = google && std::env::args().any(|arg| arg == "--signed-out");
                let selection = if signed_out {
                    Some(ModelSelection(serde_json::json!({
                        "instanceId": "antigravity_studio", "model": "gemini-pro",
                    })))
                } else {
                    models.first().map(ModelChoice::selection)
                };
                let favorites = if google {
                    models
                        .iter()
                        .map(|choice| ModelFavorite {
                            provider: choice.instance_id.clone(),
                            model: choice.slug.clone(),
                        })
                        .collect()
                } else {
                    testing::model_picker_favorites()
                };
                cx.new(|cx| {
                    let picker = cx.new(|cx| ModelPicker::new(Anchor::BottomRight, window, cx));
                    let shown = ModelPickerState {
                        providers: providers.into(),
                        models: models.into(),
                        favorites: favorites.into(),
                        selection,
                        ..ModelPickerState::default()
                    };
                    let mut example = Example { picker, shown };
                    example.give(window, cx);
                    example.picker.update(cx, |picker, cx| {
                        picker.set_open(!signed_out, window, cx);
                    });
                    example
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
