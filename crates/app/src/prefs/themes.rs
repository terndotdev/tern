//! The user's theme library and the temporary palette held by an open editor.

use std::collections::BTreeMap;
use std::io;
use std::sync::Arc;

use gpui_kit::component::ThemeMode;
use gpui_kit::{App, EntityId, Global};
use serde_json::{Value, json};
use tern_ui::theme::custom::{CustomTheme, MODES, Palette};

use super::{get, save};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Library {
    custom: BTreeMap<String, CustomTheme>,
    selected: BTreeMap<ThemeMode, String>,
}

fn key(name: &str) -> String {
    name.to_lowercase()
}

#[derive(Debug)]
pub enum Error {
    Duplicate,
    Changed,
    Write(io::Error),
}

impl Library {
    pub fn themes(&self) -> impl Iterator<Item = &CustomTheme> {
        self.custom.values()
    }

    pub fn selected(&self, mode: ThemeMode) -> Option<&CustomTheme> {
        self.custom.get(self.selected.get(&mode)?)
    }

    pub(super) fn from_json(value: &Value) -> Self {
        let mut library = Self::default();
        for entry in value["custom"].as_array().into_iter().flatten() {
            if let Ok(theme) = CustomTheme::from_json(entry) {
                library.custom.entry(key(&theme.name)).or_insert(theme);
            }
        }
        for mode in MODES {
            if let Some(name) = value[mode.name()].as_str() {
                let _ = library.select(mode, Some(name));
            }
        }
        library
    }

    pub(super) fn to_json(&self) -> Value {
        json!({
            "custom": self.custom.values().map(CustomTheme::to_json).collect::<Vec<_>>(),
            "light": self.selected.get(&ThemeMode::Light),
            "dark": self.selected.get(&ThemeMode::Dark),
        })
    }

    fn select(&mut self, mode: ThemeMode, name: Option<&str>) -> Result<(), Error> {
        if let Some(name) = name {
            let id = key(name);
            if self
                .custom
                .get(&id)
                .and_then(|theme| theme.palette(mode))
                .is_none()
            {
                return Err(Error::Changed);
            }
            self.selected.insert(mode, id);
        } else {
            self.selected.remove(&mode);
        }
        Ok(())
    }

    fn save_theme(
        &mut self,
        theme: CustomTheme,
        original: Option<&CustomTheme>,
        mode: ThemeMode,
    ) -> Result<(), Error> {
        let id = key(&theme.name);
        let old = original.map(|theme| key(&theme.name));
        if id == "tern light"
            || id == "tern dark"
            || (old.as_ref() != Some(&id) && self.custom.contains_key(&id))
        {
            return Err(Error::Duplicate);
        }
        if let Some((old, original)) = old.zip(original) {
            if self.custom.get(&old) != Some(original) {
                return Err(Error::Changed);
            }
            self.custom.remove(&old);
            for selected in self.selected.values_mut().filter(|name| **name == old) {
                *selected = id.clone();
            }
        }
        self.custom.insert(id.clone(), theme);
        self.select(mode, Some(&id))
    }

    fn delete(&mut self, theme: &CustomTheme) -> Result<(), Error> {
        let id = key(&theme.name);
        if self.custom.get(&id) != Some(theme) {
            return Err(Error::Changed);
        }
        self.custom.remove(&id);
        // A missing selection means that appearance's built-in theme.
        self.selected.retain(|_, selected| *selected != id);
        Ok(())
    }
}

pub fn select(mode: ThemeMode, name: Option<&str>, cx: &mut App) -> Result<(), Error> {
    update(cx, |library| library.select(mode, name))
}

pub fn save_theme(
    theme: CustomTheme,
    original: Option<&CustomTheme>,
    mode: ThemeMode,
    cx: &mut App,
) -> Result<(), Error> {
    update(cx, |library| library.save_theme(theme, original, mode))
}

pub fn delete(theme: &CustomTheme, cx: &mut App) -> Result<(), Error> {
    update(cx, |library| library.delete(theme))
}

fn update(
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
    use super::*;
    use crate::prefs::{Appearance, Prefs, merged, parse, save_at};

    fn harbor() -> CustomTheme {
        let mut theme = CustomTheme::new(ThemeMode::Dark).named("Harbor").unwrap();
        theme.set_palette(ThemeMode::Light, Palette::default());
        theme
    }

    #[test]
    fn old_preferences_migrate_and_other_settings_survive_theme_transactions() {
        let old = r#"{"appearance":"dark","language":"ko","textSize":18,"unknown":[2]}"#;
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
        assert_eq!(value["unknown"], json!([2]));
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
    fn stale_and_duplicate_edits_leave_the_library_intact() {
        let mut library = Library::default();
        let original = harbor();
        library
            .save_theme(original.clone(), None, ThemeMode::Light)
            .unwrap();
        let renamed = original.clone().named("Cove").unwrap();
        library
            .save_theme(renamed.clone(), Some(&original), ThemeMode::Dark)
            .unwrap();
        assert_eq!(library.selected(ThemeMode::Light), Some(&renamed));
        assert_eq!(library.selected(ThemeMode::Dark), Some(&renamed));
        let same_name = harbor().named("cove").unwrap();
        assert!(matches!(
            library.save_theme(same_name, None, ThemeMode::Light),
            Err(Error::Duplicate)
        ));
        assert!(matches!(library.delete(&original), Err(Error::Changed)));
        assert!(matches!(
            library.save_theme(original.clone(), Some(&original), ThemeMode::Light),
            Err(Error::Changed)
        ));
        let builtin = harbor().named("tern Dark").unwrap();
        assert!(matches!(
            library.save_theme(builtin, None, ThemeMode::Dark),
            Err(Error::Duplicate)
        ));
        assert_eq!(library.themes().collect::<Vec<_>>(), [&renamed]);
    }

    #[test]
    fn unavailable_selection_falls_back_without_losing_other_preferences() {
        let json =
            r#"{"appearance":"light","themes":{"light":"missing","custom":[{}]},"unknown":7}"#;
        let prefs = parse(json);
        assert_eq!(prefs.themes, Arc::default());
        assert_eq!(prefs.appearance, Appearance::Light);
        let merged: Value = serde_json::from_str(&merged(Some(json), &Prefs::default())).unwrap();
        assert_eq!(merged["unknown"], 7);
    }
}

#[cfg(test)]
mod preview_test;
