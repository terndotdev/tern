//! Native palette overrides. Every editable role starts with a value in tern.json.

mod import;

use std::collections::BTreeMap;
use std::rc::Rc;

use gpui_kit::component::{ThemeConfig, ThemeMode, try_parse_color};
use gpui_kit::{Hsla, Rgba, rgba};
use serde_json::{Value, json};

use super::theme_entry;

pub use import::{MAX_THEME_BYTES, import_theme};

pub const MODES: [ThemeMode; 2] = [ThemeMode::Light, ThemeMode::Dark];

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    TooLarge,
    Json,
    Version,
    Name,
    Mode,
    Colors,
    Role(String),
    Color(String),
    Css,
    VsCodeBackground,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Color(u32);

impl Color {
    pub fn parse(text: &str) -> Option<Self> {
        let hex = text.trim().strip_prefix('#')?;
        if !matches!(hex.len(), 3 | 4 | 6 | 8) || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let full = if hex.len() <= 4 {
            hex.chars().flat_map(|c| [c, c]).collect()
        } else {
            hex.to_owned()
        };
        let value = u32::from_str_radix(&full, 16).ok()?;
        Some(Self(if full.len() == 6 {
            (value << 8) | 255
        } else {
            value
        }))
    }

    pub fn from_hsla(color: Hsla) -> Self {
        let Rgba { r, g, b, a } = color.to_rgb();
        Self(u32::from_be_bytes(
            [r, g, b, a].map(|n| (n * 255.).round() as u8),
        ))
    }

    pub fn hex(self) -> String {
        if self.0 & 255 == 255 {
            format!("#{:06x}", self.0 >> 8)
        } else {
            format!("#{:08x}", self.0)
        }
    }

    pub fn to_hsla(self) -> Hsla {
        rgba(self.0).into()
    }

    pub fn rgb(self) -> [u8; 3] {
        let [r, g, b, _] = self.0.to_be_bytes();
        [r, g, b]
    }

    fn opaque(self) -> bool {
        self.0 & 255 == 255
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Role {
    group: &'static str,
    key: &'static str,
}

impl Role {
    pub fn token(self) -> String {
        match self.group {
            "colors" => self.key.to_owned(),
            group => format!("{group}.{}", self.key),
        }
    }

    pub fn group(self) -> &'static str {
        self.group
    }
}

pub fn roles() -> &'static [Role] {
    static ROLES: std::sync::LazyLock<Vec<Role>> =
        std::sync::LazyLock::new(|| {
            let light = theme_entry(super::LIGHT);
            let dark = theme_entry(super::DARK);
            ["colors", "surfaces", "terminal", "highlight"]
                .into_iter()
                .flat_map(|group| {
                    light[group].as_object().into_iter().flatten().filter_map(
                        move |(key, value)| {
                            let color = |value: &Value| {
                                value.as_str().is_some_and(|s| try_parse_color(s).is_ok())
                            };
                            (color(value) && color(&dark[group][key])).then_some(Role {
                                group,
                                key: key.as_str(),
                            })
                        },
                    )
                })
                .collect()
        });
    &ROLES
}

pub fn role(token: &str) -> Option<Role> {
    let (group, key) = token
        .split_once('.')
        .filter(|(group, _)| matches!(*group, "surfaces" | "terminal" | "highlight"))
        .unwrap_or(("colors", token));
    roles()
        .iter()
        .copied()
        .find(|role| role.group == group && role.key == key)
}

fn css_key(token: &str) -> String {
    token.replace(['.', '_'], "-")
}

fn builtin(mode: ThemeMode) -> &'static Value {
    theme_entry(if mode.is_dark() {
        super::DARK
    } else {
        super::LIGHT
    })
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Palette(BTreeMap<String, Color>);

impl Palette {
    pub fn color(&self, role: Role, mode: ThemeMode) -> Color {
        self.0.get(&role.token()).copied().unwrap_or_else(|| {
            let color = builtin(mode)[role.group][role.key]
                .as_str()
                .unwrap_or_default();
            #[expect(
                clippy::expect_used,
                reason = "roles constructs Role only after parsing this immutable color in both modes"
            )]
            let parsed = try_parse_color(color).expect("editable built-in role has a color");
            Color::from_hsla(parsed)
        })
    }

    pub fn set(&mut self, role: Role, color: Color) -> Result<(), Error> {
        if role.group == "terminal" && !color.opaque() {
            return Err(Error::Color(role.token()));
        }
        self.0.insert(role.token(), color);
        Ok(())
    }

    pub fn reset(&mut self, role: Role) {
        self.0.remove(&role.token());
    }

    /// The Advanced editor uses CSS color declarations for native tokens.
    /// Only custom properties with literal colors enter the palette.
    pub fn declarations(&self) -> String {
        self.0
            .iter()
            .map(|(token, color)| format!("--{}: {};\n", css_key(token), color.hex()))
            .collect()
    }

    pub fn from_declarations(text: &str) -> Result<Self, Error> {
        if text.len() > MAX_THEME_BYTES {
            return Err(Error::TooLarge);
        }
        let mut result = Self::default();
        let text = text.trim();
        let body = text.strip_prefix(":root").map_or(Ok(text), |block| {
            block
                .trim()
                .strip_prefix('{')
                .and_then(|body| body.strip_suffix('}'))
                .ok_or(Error::Css)
        })?;
        for declaration in body
            .split(';')
            .map(str::trim)
            .filter(|text| !text.is_empty())
        {
            let (key, value) = declaration.split_once(':').ok_or(Error::Css)?;
            let key = key.trim().strip_prefix("--").ok_or(Error::Css)?;
            let role = import::css_alias(key)
                .and_then(role)
                .or_else(|| {
                    roles()
                        .iter()
                        .copied()
                        .find(|role| css_key(&role.token()) == key)
                })
                .ok_or_else(|| Error::Role(key.chars().take(80).collect()))?;
            let color = import::literal(value).ok_or_else(|| Error::Color(role.token()))?;
            result.set(role, color)?;
        }
        Ok(result)
    }

    fn insert(&mut self, token: &str, value: &str) -> Result<(), Error> {
        let role = role(token).ok_or_else(|| Error::Role(token.chars().take(80).collect()))?;
        let color = Color::parse(value).ok_or_else(|| Error::Color(role.token()))?;
        self.set(role, color)
    }

    fn from_json(value: &Value) -> Result<Self, Error> {
        let mut palette = Self::default();
        for (token, color) in value.as_object().ok_or(Error::Colors)? {
            palette.insert(token, color.as_str().unwrap_or_default())?;
        }
        Ok(palette)
    }

    fn to_json(&self) -> Value {
        Value::Object(
            self.0
                .iter()
                .map(|(name, color)| (name.clone(), json!(color.hex())))
                .collect(),
        )
    }

    pub(super) fn config(&self, mode: ThemeMode, name: &str) -> Rc<ThemeConfig> {
        let mut entry = builtin(mode).clone();
        entry["name"] = json!(name);
        for (token, color) in &self.0 {
            #[expect(
                clippy::expect_used,
                reason = "only set inserts keys, using Role::token from the fixed registry checked by editable_roles_round_trip"
            )]
            let role = role(token).expect("palette contains only editable roles");
            entry[role.group][role.key] = json!(color.hex());
        }
        #[expect(
            clippy::expect_used,
            reason = "only string names and validated hex colors replace strings in the bundled configs checked by editable_roles_round_trip"
        )]
        let config =
            serde_json::from_value(entry).expect("native color overrides keep the theme schema");
        Rc::new(config)
    }

    pub(super) fn has(&self, token: &str) -> bool {
        self.0.contains_key(token)
    }

    pub(super) fn extra(&self, group: &str, key: &str) -> Option<Color> {
        self.0.get(&format!("{group}.{key}")).copied()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CustomTheme {
    pub name: String,
    pub primary: ThemeMode,
    palettes: BTreeMap<ThemeMode, Palette>,
}

impl CustomTheme {
    pub fn new(mode: ThemeMode) -> Self {
        Self {
            name: String::new(),
            primary: mode,
            palettes: [(mode, Palette::default())].into(),
        }
    }

    pub fn named(mut self, name: &str) -> Result<Self, Error> {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > 48 || name.chars().any(char::is_control) {
            return Err(Error::Name);
        }
        self.name = name.to_owned();
        Ok(self)
    }

    pub fn palette(&self, mode: ThemeMode) -> Option<&Palette> {
        self.palettes.get(&mode)
    }

    pub fn set_palette(&mut self, mode: ThemeMode, palette: Palette) {
        self.palettes.insert(mode, palette);
    }

    /// For persisted preferences, only accept the format tern writes.
    pub fn from_json(value: &Value) -> Result<Self, Error> {
        Self::decode(value, Palette::from_json)
    }

    fn decode(
        value: &Value,
        parse_colors: impl Fn(&Value) -> Result<Palette, Error>,
    ) -> Result<Self, Error> {
        if value["version"].as_u64() != Some(1) {
            return Err(Error::Version);
        }
        let mode = parse_mode(&value["appearance"])?;
        let mut theme = Self::new(mode).named(value["name"].as_str().unwrap_or_default())?;
        theme.set_palette(mode, parse_colors(&value["colors"])?);
        if let Some(variants) = value.get("variants") {
            for (key, colors) in variants.as_object().ok_or(Error::Mode)? {
                let variant = parse_mode(&json!(key))?;
                if variant == mode {
                    return Err(Error::Mode);
                }
                theme.set_palette(variant, parse_colors(colors)?);
            }
        }
        Ok(theme)
    }

    pub fn to_json(&self) -> Value {
        let mut file = json!({
            "version": 1,
            "name": self.name,
            "appearance": self.primary.name(),
            "colors": self.palettes[&self.primary].to_json(),
        });
        if let Some((variant, palette)) = self
            .palettes
            .iter()
            .find(|(mode, _)| **mode != self.primary)
        {
            file["variants"] = json!({(variant.name()): palette.to_json()});
        }
        file
    }
}

fn parse_mode(value: &Value) -> Result<ThemeMode, Error> {
    MODES
        .into_iter()
        .find(|mode| value.as_str() == Some(mode.name()))
        .ok_or(Error::Mode)
}

#[cfg(test)]
mod tests;
