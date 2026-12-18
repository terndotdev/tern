//! A theme library kept in memory, for tests and examples that run with no
//! settings file behind them. Behind the `testing` feature.

use std::sync::Arc;

use gpui_kit::component::ThemeMode;
use gpui_kit::{App, Context, EntityId, Global, Subscription};
use serde_json::json;
use tern_ui::theme::custom::Palette;

use crate::library::{self, Library};
use crate::{Host, ThemesView};

/// Two custom themes: Harbor, dark with a light variant and chosen for dark,
/// and Night, dark only.
pub fn library() -> Library {
    Library::from_json(&json!({
        "custom": [
            {
                "version": 2,
                "name": "Harbor",
                "appearance": "dark",
                "colors": {
                    "ui.background": "#193247",
                    "ui.foreground": "#e6edf3",
                    "ui.primary.background": "#3b82f6",
                    "ui.sidebar.background": "#0f2233",
                    "ui.border": "#2c4a63"
                },
                "variants": {
                    "light": {
                        "ui.background": "#f4f7fa",
                        "ui.foreground": "#1f2a37",
                        "ui.primary.background": "#1d6fd8"
                    }
                }
            },
            {
                "version": 2,
                "name": "Night",
                "appearance": "dark",
                "colors": { "ui.background": "#101418", "ui.foreground": "#d4d4d8" }
            }
        ],
        "dark": "Harbor"
    }))
}

/// The library a [`FakeHost`] keeps, and the palette an editor previews.
#[derive(Default)]
struct Fake {
    library: Arc<Library>,
    preview: Option<(EntityId, ThemeMode, Palette)>,
}

impl Global for Fake {}

/// The section's way to a library kept in memory. Its changes last until the
/// app quits, and tern follows the system's appearance, as the app does when
/// set to.
pub struct FakeHost;

impl FakeHost {
    /// Keeps `library` in memory and draws the windows in its themes.
    pub fn install(library: Library, cx: &mut App) {
        cx.set_global(Fake {
            library: Arc::new(library),
            preview: None,
        });
        apply(cx);
    }

    /// Draws the windows again in the appearance the system now shows.
    pub fn refresh(cx: &mut App) {
        apply(cx);
    }
}

impl Host for FakeHost {
    fn library(&self, cx: &App) -> Arc<Library> {
        cx.try_global::<Fake>()
            .map(|fake| fake.library.clone())
            .unwrap_or_default()
    }

    fn update(&self, change: library::Change<'_>, cx: &mut App) -> Result<(), library::Error> {
        let mut library = self.library(cx);
        change(Arc::make_mut(&mut library))?;
        cx.default_global::<Fake>().library = library;
        apply(cx);
        Ok(())
    }

    fn preview_in_use(&self, owner: EntityId, cx: &App) -> bool {
        cx.try_global::<Fake>()
            .and_then(|fake| fake.preview.as_ref())
            .is_some_and(|(holder, ..)| *holder != owner)
    }

    fn preview(&self, owner: EntityId, mode: ThemeMode, palette: Palette, cx: &mut App) {
        cx.default_global::<Fake>().preview = Some((owner, mode, palette));
        apply(cx);
    }

    fn clear_preview(&self, owner: EntityId, cx: &mut App) {
        let fake = cx.default_global::<Fake>();
        if fake
            .preview
            .as_ref()
            .is_some_and(|(holder, ..)| *holder == owner)
        {
            fake.preview = None;
            apply(cx);
        }
    }

    fn observe(&self, cx: &mut Context<ThemesView>) -> Subscription {
        cx.observe_global::<Fake>(|_, cx| cx.notify())
    }
}

/// Draws the windows in the preview, or in the themes the library chose, as
/// the app's prefs do.
fn apply(cx: &mut App) {
    let Some(fake) = cx.try_global::<Fake>() else {
        return;
    };
    let preview = fake.preview.as_ref();
    let mode = preview.map_or_else(|| cx.window_appearance().into(), |(_, mode, _)| *mode);
    let palette = |mode| {
        if let Some((_, _, palette)) = preview.filter(|(_, preview, _)| *preview == mode) {
            return Some(("tern Preview", palette.clone()));
        }
        let theme = fake.library.selected(mode)?;
        Some((theme.name.as_str(), theme.palette(mode)?.clone()))
    };
    let light = palette(ThemeMode::Light).map(|(name, palette)| (name.to_owned(), palette));
    let dark = palette(ThemeMode::Dark).map(|(name, palette)| (name.to_owned(), palette));
    tern_ui::theme::apply_palettes(
        light
            .as_ref()
            .map(|(name, palette)| (name.as_str(), palette)),
        dark.as_ref()
            .map(|(name, palette)| (name.as_str(), palette)),
        mode,
        cx,
    );
    tern_ui::surfaces::apply_backdrop(cx);
}
