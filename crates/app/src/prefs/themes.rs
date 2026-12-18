//! The user's theme library, which `tern-themes-view` holds, as the prefs
//! keep it, and the temporary palette held by an open editor.

use std::sync::Arc;

use gpui_kit::component::ThemeMode;
use gpui_kit::{App, EntityId, Global};
use tern_ui::theme::custom::Palette;

pub use tern_themes_view::library::{Error, Library};

use super::{get, save};

/// Changes the library, keeps it for the next launch, and draws tern in the
/// themes it then selects.
pub fn update(
    cx: &mut App,
    change: impl FnOnce(&mut Library) -> Result<(), Error>,
) -> Result<(), Error> {
    let mut prefs = get(cx);
    change(Arc::make_mut(&mut prefs.themes))?;
    save(&prefs).map_err(Error::Write)?;
    cx.set_global(prefs);
    super::apply_appearance(None, cx);
    Ok(())
}

pub(super) struct Preview {
    owner: EntityId,
    pub mode: ThemeMode,
    pub palette: Palette,
}

impl Global for Preview {}

pub fn preview_in_use(owner: EntityId, cx: &App) -> bool {
    cx.try_global::<Preview>()
        .is_some_and(|preview| preview.owner != owner)
}

pub fn preview(owner: EntityId, mode: ThemeMode, palette: Palette, cx: &mut App) {
    cx.set_global(Preview {
        owner,
        mode,
        palette,
    });
    super::apply_appearance(None, cx);
}

pub fn clear_preview(owner: EntityId, cx: &mut App) {
    if cx
        .try_global::<Preview>()
        .is_some_and(|preview| preview.owner == owner)
    {
        cx.remove_global::<Preview>();
        super::apply_appearance(None, cx);
    }
}

#[cfg(test)]
mod tests {
    use serde_json::Value;
    use tern_ui::theme::custom::{CustomTheme, MODES};

    use super::*;
    use crate::prefs::{Appearance, parse, save_at};

    fn harbor() -> CustomTheme {
        let mut theme = CustomTheme::new(ThemeMode::Dark).named("Harbor").unwrap();
        theme.set_palette(ThemeMode::Light, Palette::default());
        theme
    }

    #[test]
    fn old_preferences_migrate_and_other_settings_survive_theme_transactions() {
        let old = r#"{"appearance":"dark","language":"ko","textSize":18,"retired":[2]}"#;
        let mut prefs = parse(old);
        assert_eq!(prefs.appearance, Appearance::Dark);
        assert!(prefs.themes.selected(ThemeMode::Dark).is_none());

        let scratch = tempfile::tempdir().unwrap();
        let path = scratch.path().join("settings.json");
        std::fs::write(&path, old).unwrap();
        let library = Arc::make_mut(&mut prefs.themes);
        let theme = harbor();
        library
            .save_theme(theme.clone(), None, ThemeMode::Dark)
            .unwrap();
        library.select(ThemeMode::Light, Some(&theme.name)).unwrap();
        save_at(&path, &prefs).unwrap();

        let saved = std::fs::read_to_string(&path).unwrap();
        assert_eq!(parse(&saved), prefs);
        let value: Value = serde_json::from_str(&saved).unwrap();
        assert!(value.get("retired").is_none());
        assert_eq!(value["language"], "ko");
        assert_eq!(value["textSize"], 18);

        Arc::make_mut(&mut prefs.themes).delete(&theme).unwrap();
        save_at(&path, &prefs).unwrap();
        let reloaded = parse(&std::fs::read_to_string(&path).unwrap());
        assert_eq!(reloaded.appearance, Appearance::Dark);
        assert_eq!(reloaded.themes.themes().count(), 0);
        for mode in MODES {
            assert!(reloaded.themes.selected(mode).is_none());
        }
    }

    #[test]
    fn unavailable_selection_falls_back_without_losing_other_preferences() {
        let json = r#"{"appearance":"light","themes":{"light":"missing","custom":[{}]}}"#;
        let prefs = parse(json);
        assert_eq!(prefs.themes, Arc::default());
        assert_eq!(prefs.appearance, Appearance::Light);
    }
}

#[cfg(test)]
mod preview_test;
