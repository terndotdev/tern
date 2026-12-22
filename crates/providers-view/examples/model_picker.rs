//! The composer's model picker on fake providers, without a server:
//! `cargo run -p tern-providers-view --example model_picker`.
//!
//! Click the trigger button (or press Enter/arrows/Cmd-1..9) to pick models,
//! star or unstar favorites, and toggle reasoning effort, speed, or Ultracode.
//! Pass `--google` to show two Google accounts and their badges in Favorites.
//! Add `--signed-out` to start with a now signed-out Google account selected.

use std::cell::RefCell;
use std::rc::Rc;

use gpui_kit::component::{ActiveTheme as _, Theme, h_flex, v_flex};
use gpui_kit::*;
use tern_protocol::server::{ModelFavorite, ServerConfig, ServerProvider};
use tern_protocol::shell::ModelSelection;
use tern_providers::model_picker as logic;
use tern_providers::models::{self, ModelChoice, OptionValue};
use tern_providers::testing;
use tern_providers_view::model_picker::{self, ModelPicker, ModelPickerHost, ModelPickerState};
use tern_ui::text;

struct FakeState {
    providers: Vec<ServerProvider>,
    models: Vec<ModelChoice>,
    favorites: Vec<ModelFavorite>,
    selection: Option<ModelSelection>,
}

struct FakeHost {
    state: Rc<RefCell<FakeState>>,
    example: WeakEntity<Example>,
}

impl ModelPickerHost for FakeHost {
    fn state(&self, _: &App) -> ModelPickerState {
        let state = self.state.borrow();
        ModelPickerState {
            enabled: true,
            models: state.models.clone(),
            providers: state.providers.clone(),
            favorites: state.favorites.clone(),
            selection: state.selection.clone(),
        }
    }

    fn on_open_change(&self, _: bool, _: &mut Window, cx: &mut App) {
        let _ = self.example.update(cx, |_, cx| cx.notify());
    }

    fn pick_model(&self, choice: &ModelChoice, cx: &mut App) {
        {
            let mut state = self.state.borrow_mut();
            state.selection = Some(choice.selection());
        }
        let _ = self.example.update(cx, |_, cx| cx.notify());
    }

    fn toggle_favorite(&self, choice: &ModelChoice, favorite: bool, cx: &mut App) {
        {
            let mut state = self.state.borrow_mut();
            state.favorites = logic::set_favorite(
                &state.favorites,
                &choice.instance_id,
                &choice.slug,
                favorite,
            );
        }
        let _ = self.example.update(cx, |_, cx| cx.notify());
    }

    fn set_option(&self, id: &str, value: OptionValue, cx: &mut App) {
        {
            let mut state = self.state.borrow_mut();
            if let Some(current) = state.selection.as_ref() {
                state.selection = Some(models::with_option(current, id, value));
            }
        }
        let _ = self.example.update(cx, |_, cx| cx.notify());
    }
}

struct Example {
    picker: Entity<ModelPicker>,
    state: Rc<RefCell<FakeState>>,
}

impl Render for Example {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let snapshot = {
            let state = self.state.borrow();
            ModelPickerState {
                enabled: true,
                models: state.models.clone(),
                providers: state.providers.clone(),
                favorites: state.favorites.clone(),
                selection: state.selection.clone(),
            }
        };
        let control = self
            .picker
            .read(cx)
            .render_control(self.picker.clone(), &snapshot, cx);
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
                let state = Rc::new(RefCell::new(FakeState {
                    providers,
                    models,
                    favorites,
                    selection,
                }));
                cx.new(|cx| {
                    let host = FakeHost {
                        state: Rc::clone(&state),
                        example: cx.weak_entity(),
                    };
                    let picker = cx.new(|cx| ModelPicker::new(host, window, cx));
                    let snapshot = {
                        let s = state.borrow();
                        ModelPickerState {
                            enabled: true,
                            models: s.models.clone(),
                            providers: s.providers.clone(),
                            favorites: s.favorites.clone(),
                            selection: s.selection.clone(),
                        }
                    };
                    picker.update(cx, |picker, cx| {
                        picker.set_open_with_state(!signed_out, &snapshot, window, cx);
                    });
                    Example { picker, state }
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
