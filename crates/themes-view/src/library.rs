//! The user's theme library: the custom themes and the one chosen for each
//! appearance. The app keeps it with the other settings.

use std::collections::BTreeMap;
use std::io;

use gpui_kit::component::ThemeMode;
use serde_json::{Value, json};
use tern_ui::theme::custom::{CustomTheme, MODES};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Library {
    custom: BTreeMap<String, CustomTheme>,
    selected: BTreeMap<ThemeMode, String>,
}

fn key(name: &str) -> String {
    name.to_lowercase()
}

/// The built-in theme's name in the library.
pub const BUILT_IN_NAME: &str = "tern";

/// Names a new custom theme cannot take, in lowercase: the built-in theme's,
/// and `tern Light` and `tern Dark`, as it was listed before.
const RESERVED: [&str; 3] = [BUILT_IN_NAME, "tern light", "tern dark"];

/// A change to the library, which the app makes and keeps.
pub type Change<'a> = Box<dyn FnOnce(&mut Library) -> Result<(), Error> + 'a>;

/// Why a change to the library was refused.
#[derive(Debug)]
pub enum Error {
    /// Another custom theme has the name.
    Duplicate,
    /// The name is the built-in theme's, or one it had before.
    Reserved,
    /// The theme changed or went since the editor read it.
    Changed,
    /// The app could not keep the library with the other settings.
    Write(io::Error),
}

impl Library {
    pub fn themes(&self) -> impl Iterator<Item = &CustomTheme> {
        self.custom.values()
    }

    pub fn selected(&self, mode: ThemeMode) -> Option<&CustomTheme> {
        self.custom.get(self.selected.get(&mode)?)
    }

    pub fn from_json(value: &Value) -> Self {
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

    pub fn to_json(&self) -> Value {
        json!({
            "custom": self.custom.values().map(CustomTheme::to_json).collect::<Vec<_>>(),
            "light": self.selected.get(&ThemeMode::Light),
            "dark": self.selected.get(&ThemeMode::Dark),
        })
    }

    /// Chooses a theme for one appearance. `None` is the built-in theme.
    pub fn select(&mut self, mode: ThemeMode, name: Option<&str>) -> Result<(), Error> {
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

    /// Uses a theme for every appearance it has a palette for, leaving the
    /// others on their current choice. `None` is the built-in theme, which has
    /// both.
    pub fn use_theme(&mut self, name: Option<&str>) -> Result<(), Error> {
        let Some(name) = name else {
            self.selected.clear();
            return Ok(());
        };
        let id = key(name);
        let theme = self.custom.get(&id).ok_or(Error::Changed)?;
        let modes: Vec<ThemeMode> = MODES
            .into_iter()
            .filter(|mode| theme.palette(*mode).is_some())
            .collect();
        for mode in modes {
            self.selected.insert(mode, id.clone());
        }
        Ok(())
    }

    /// Saves `theme`, in place of `original` when it was edited, and
    /// chooses it for `mode`.
    pub fn save_theme(
        &mut self,
        theme: CustomTheme,
        original: Option<&CustomTheme>,
        mode: ThemeMode,
    ) -> Result<(), Error> {
        let id = key(&theme.name);
        let old = original.map(|theme| key(&theme.name));
        // A theme saved under a reserved name before it was reserved keeps it.
        if old.as_ref() != Some(&id) {
            if RESERVED.contains(&id.as_str()) {
                return Err(Error::Reserved);
            }
            if self.custom.contains_key(&id) {
                return Err(Error::Duplicate);
            }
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

    /// Deletes a theme. The appearances it was chosen for return to the
    /// built-in theme.
    pub fn delete(&mut self, theme: &CustomTheme) -> Result<(), Error> {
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

/// The palette the editor opens on: the one for the appearance on screen, or
/// the theme's only palette when it has none for it.
pub fn editor_mode(theme: &CustomTheme, on_screen: ThemeMode) -> ThemeMode {
    if theme.palette(on_screen).is_some() {
        on_screen
    } else {
        theme.primary
    }
}

#[cfg(test)]
mod tests {
    use tern_ui::theme::custom::Palette;

    use super::*;

    fn harbor() -> CustomTheme {
        let mut theme = CustomTheme::new(ThemeMode::Dark).named("Harbor").unwrap();
        theme.set_palette(ThemeMode::Light, Palette::default());
        theme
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
        assert_eq!(library.themes().collect::<Vec<_>>(), [&renamed]);
    }

    #[test]
    fn using_a_theme_sets_every_appearance_it_has_and_keeps_the_rest() {
        let mut library = Library::default();
        let both = harbor();
        let dark = CustomTheme::new(ThemeMode::Dark).named("Night").unwrap();
        library
            .save_theme(both.clone(), None, ThemeMode::Dark)
            .unwrap();
        library
            .save_theme(dark.clone(), None, ThemeMode::Dark)
            .unwrap();
        library.select(ThemeMode::Light, None).unwrap();

        library.use_theme(Some("harbor")).unwrap();
        assert_eq!(library.selected(ThemeMode::Light), Some(&both));
        assert_eq!(library.selected(ThemeMode::Dark), Some(&both));

        // A theme with one palette leaves the other appearance as it was.
        library.use_theme(Some(&dark.name)).unwrap();
        assert_eq!(library.selected(ThemeMode::Light), Some(&both));
        assert_eq!(library.selected(ThemeMode::Dark), Some(&dark));

        library.use_theme(None).unwrap();
        for mode in MODES {
            assert!(library.selected(mode).is_none());
        }

        let before = library.clone();
        assert!(matches!(
            library.use_theme(Some("missing")),
            Err(Error::Changed)
        ));
        assert_eq!(library, before);
    }

    #[test]
    fn the_built_in_names_are_reserved_but_a_saved_one_still_loads_and_saves() {
        let mut library = Library::default();
        for name in ["tern", "TERN", "tern Light", "tern dark"] {
            let theme = harbor().named(name).unwrap();
            assert!(matches!(
                library.save_theme(theme, None, ThemeMode::Dark),
                Err(Error::Reserved)
            ));
        }
        let harbor = harbor();
        library
            .save_theme(harbor.clone(), None, ThemeMode::Dark)
            .unwrap();
        assert!(matches!(
            library.save_theme(
                harbor.clone().named("tern").unwrap(),
                Some(&harbor),
                ThemeMode::Dark
            ),
            Err(Error::Reserved)
        ));

        let saved = CustomTheme::new(ThemeMode::Dark).named("tern").unwrap();
        let json = json!({ "custom": [saved.to_json()], "dark": "tern" });
        let mut library = Library::from_json(&json);
        assert_eq!(library.selected(ThemeMode::Dark), Some(&saved));
        let mut edited = saved.clone();
        edited.set_palette(ThemeMode::Light, Palette::default());
        library
            .save_theme(edited.clone(), Some(&saved), ThemeMode::Light)
            .unwrap();
        assert_eq!(library.selected(ThemeMode::Light), Some(&edited));
    }

    #[test]
    fn the_editor_opens_on_the_appearance_on_screen_or_the_only_palette() {
        let both = harbor();
        let dark = CustomTheme::new(ThemeMode::Dark);
        for mode in MODES {
            assert_eq!(editor_mode(&both, mode), mode);
            assert_eq!(editor_mode(&dark, mode), ThemeMode::Dark);
        }
    }
}
