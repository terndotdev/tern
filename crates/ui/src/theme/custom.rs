//! Native palette overrides. Every editable role starts with a value in tern.json.
//!
//! A role is named by its namespace, then its key there: `ui.*` for
//! gpui-component's colors, `surface.*` for tern's own surfaces, `editor.*`
//! for the code editor and its diff and diagnostic marks, `syntax.*` for the
//! colors code is highlighted in and `terminal.*` for the 16 ANSI colors.
//! Format version 1 named them after tern.json's objects instead, and could
//! not name the syntax colors; tern still reads it (`legacy_role`) and
//! writes version 2.

mod import;

use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;
use std::sync::LazyLock;

use gpui_kit::component::{ThemeConfig, ThemeMode, try_parse_color};
use gpui_kit::{Hsla, Rgba, rgba};
use serde_json::{Value, json};

use super::theme_entry;

pub use import::{MAX_THEME_BYTES, import_theme};

pub const MODES: [ThemeMode; 2] = [ThemeMode::Light, ThemeMode::Dark];

/// The format version tern writes.
const VERSION: u64 = 2;

/// Roles version 1 could name that tern.json no longer has. They never
/// changed a color, since gpui-component reads no such key, so a theme that
/// sets them loads without them.
const RETIRED: [&str; 3] = [
    "highlight.conflict",
    "highlight.hidden",
    "highlight.predictive",
];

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

/// Where a role belongs, which is the first part of its token.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Namespace {
    Ui,
    Surface,
    Editor,
    Syntax,
    Terminal,
}

impl Namespace {
    pub const ALL: [Self; 5] = [
        Self::Ui,
        Self::Surface,
        Self::Editor,
        Self::Syntax,
        Self::Terminal,
    ];

    pub fn prefix(self) -> &'static str {
        match self {
            Self::Ui => "ui",
            Self::Surface => "surface",
            Self::Editor => "editor",
            Self::Syntax => "syntax",
            Self::Terminal => "terminal",
        }
    }

    /// The object of a tern.json entry that holds the namespace's colors.
    fn colors(self, entry: &Value) -> &Value {
        match self {
            Self::Ui => &entry["colors"],
            Self::Surface => &entry["surfaces"],
            Self::Editor => &entry["highlight"],
            Self::Syntax => &entry["highlight"]["syntax"],
            Self::Terminal => &entry["terminal"],
        }
    }

    fn colors_mut(self, entry: &mut Value) -> &mut Value {
        match self {
            Self::Ui => &mut entry["colors"],
            Self::Surface => &mut entry["surfaces"],
            Self::Editor => &mut entry["highlight"],
            Self::Syntax => &mut entry["highlight"]["syntax"],
            Self::Terminal => &mut entry["terminal"],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Role {
    namespace: Namespace,
    /// The key in the namespace's object of tern.json.
    key: &'static str,
}

impl Role {
    pub fn token(self) -> String {
        match self.namespace {
            // The editor's own colors already start with its name.
            Namespace::Editor if self.key.starts_with("editor.") => self.key.to_owned(),
            namespace => format!("{}.{}", namespace.prefix(), self.key),
        }
    }

    pub fn namespace(self) -> Namespace {
        self.namespace
    }

    /// The name format version 1 gave the role, when it had one.
    fn legacy_token(self) -> Option<String> {
        let key = self.key;
        match self.namespace {
            Namespace::Ui => Some(key.to_owned()),
            Namespace::Surface => Some(format!("surfaces.{key}")),
            Namespace::Editor => Some(format!("highlight.{key}")),
            Namespace::Syntax => None,
            Namespace::Terminal => Some(format!("terminal.{key}")),
        }
    }

    /// The role's color in a tern.json entry. A syntax role's entry is a
    /// style, whose font settings stay as they are.
    fn value(self, entry: &Value) -> &Value {
        let value = &self.namespace.colors(entry)[self.key];
        if self.namespace == Namespace::Syntax {
            &value["color"]
        } else {
            value
        }
    }

    fn value_mut(self, entry: &mut Value) -> &mut Value {
        let value = &mut self.namespace.colors_mut(entry)[self.key];
        if self.namespace == Namespace::Syntax {
            &mut value["color"]
        } else {
            value
        }
    }
}

/// Every role with a color in both built-in themes.
pub fn roles() -> &'static [Role] {
    static ROLES: LazyLock<Vec<Role>> = LazyLock::new(|| {
        let light = theme_entry(super::LIGHT);
        let dark = theme_entry(super::DARK);
        Namespace::ALL
            .into_iter()
            .flat_map(|namespace| {
                namespace
                    .colors(light)
                    .as_object()
                    .into_iter()
                    .flatten()
                    .filter_map(move |(key, _)| {
                        let role = Role {
                            namespace,
                            key: key.as_str(),
                        };
                        let color = |entry| {
                            role.value(entry)
                                .as_str()
                                .is_some_and(|s| try_parse_color(s).is_ok())
                        };
                        (color(light) && color(dark)).then_some(role)
                    })
            })
            .collect()
    });
    &ROLES
}

/// The role a version 2 token names.
pub fn role(token: &str) -> Option<Role> {
    static TOKENS: LazyLock<HashMap<String, Role>> =
        LazyLock::new(|| roles().iter().map(|role| (role.token(), *role)).collect());
    TOKENS.get(token).copied()
}

/// The role a version 1 token names: `Some(None)` for one tern no longer
/// keeps, which a theme may still set.
fn legacy_role(token: &str) -> Option<Option<Role>> {
    static TOKENS: LazyLock<HashMap<String, Role>> = LazyLock::new(|| {
        roles()
            .iter()
            .filter_map(|role| Some((role.legacy_token()?, *role)))
            .collect()
    });
    if RETIRED.contains(&token) {
        return Some(None);
    }
    TOKENS.get(token).copied().map(Some)
}

/// The role a CSS custom property names, without its leading `--`: a
/// version 2 token, a version 1 token or a T3 Code web variable. `Some(None)`
/// is a retired version 1 role.
fn css_role(key: &str) -> Option<Option<Role>> {
    static KEYS: LazyLock<HashMap<String, Option<Role>>> = LazyLock::new(|| {
        let legacy = roles()
            .iter()
            .filter_map(|role| Some((css_key(&role.legacy_token()?), Some(*role))));
        let retired = RETIRED.iter().map(|token| (css_key(token), None));
        // Version 2 names come last, so they win over a version 1 name that
        // reads the same.
        let current = roles()
            .iter()
            .map(|role| (css_key(&role.token()), Some(*role)));
        legacy.chain(retired).chain(current).collect()
    });
    KEYS.get(key)
        .copied()
        .or_else(|| import::css_alias(key).and_then(role).map(Some))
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

/// Which names a theme file uses for its roles.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Version {
    /// tern.json's objects: `background`, `surfaces.message`,
    /// `highlight.editor.background`, `terminal.green`.
    One,
    /// The namespaces of [`Namespace`].
    Two,
}

impl Version {
    fn read(value: &Value) -> Result<Self, Error> {
        match value["version"].as_u64() {
            Some(1) => Ok(Self::One),
            Some(VERSION) => Ok(Self::Two),
            _ => Err(Error::Version),
        }
    }

    /// The role a token of this version names, `Some(None)` for a retired
    /// one.
    fn role(self, token: &str) -> Option<Option<Role>> {
        match self {
            Self::One => legacy_role(token),
            Self::Two => role(token).map(Some),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Palette(BTreeMap<Role, Color>);

impl Palette {
    pub fn color(&self, role: Role, mode: ThemeMode) -> Color {
        self.0.get(&role).copied().unwrap_or_else(|| {
            let color = role.value(builtin(mode)).as_str().unwrap_or_default();
            #[expect(
                clippy::expect_used,
                reason = "roles constructs Role only after parsing this immutable color in both modes"
            )]
            let parsed = try_parse_color(color).expect("editable built-in role has a color");
            Color::from_hsla(parsed)
        })
    }

    pub fn set(&mut self, role: Role, color: Color) -> Result<(), Error> {
        if role.namespace == Namespace::Terminal && !color.opaque() {
            return Err(Error::Color(role.token()));
        }
        self.0.insert(role, color);
        Ok(())
    }

    pub fn reset(&mut self, role: Role) {
        self.0.remove(&role);
    }

    /// The Advanced editor uses CSS color declarations for native tokens.
    /// Only custom properties with literal colors enter the palette.
    pub fn declarations(&self) -> String {
        self.0
            .iter()
            .map(|(role, color)| format!("--{}: {};\n", css_key(&role.token()), color.hex()))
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
            let role = css_role(key).ok_or_else(|| Error::Role(key.chars().take(80).collect()))?;
            let color = import::literal(value)
                .ok_or_else(|| Error::Color(role.map_or_else(|| key.to_owned(), Role::token)))?;
            if let Some(role) = role {
                result.set(role, color)?;
            }
        }
        Ok(result)
    }

    /// A palette as tern saves it, in `version`'s names.
    fn from_json(value: &Value, version: Version) -> Result<Self, Error> {
        let mut palette = Self::default();
        for (token, color) in value.as_object().ok_or(Error::Colors)? {
            let role = version
                .role(token)
                .ok_or_else(|| Error::Role(token.chars().take(80).collect()))?;
            let color = color
                .as_str()
                .and_then(Color::parse)
                .ok_or_else(|| Error::Color(role.map_or_else(|| token.clone(), Role::token)))?;
            if let Some(role) = role {
                palette.set(role, color)?;
            }
        }
        Ok(palette)
    }

    fn to_json(&self) -> Value {
        Value::Object(
            self.0
                .iter()
                .map(|(role, color)| (role.token(), json!(color.hex())))
                .collect(),
        )
    }

    pub(super) fn config(&self, mode: ThemeMode, name: &str) -> Rc<ThemeConfig> {
        let mut entry = builtin(mode).clone();
        entry["name"] = json!(name);
        for (role, color) in &self.0 {
            *role.value_mut(&mut entry) = json!(color.hex());
        }
        #[expect(
            clippy::expect_used,
            reason = "only string names and validated hex colors replace strings in the bundled configs checked by editable_roles_round_trip"
        )]
        let config =
            serde_json::from_value(entry).expect("native color overrides keep the theme schema");
        Rc::new(config)
    }

    /// The color the palette sets for the role `key` of `namespace`, when it
    /// sets one.
    pub(super) fn extra(&self, namespace: Namespace, key: &str) -> Option<Color> {
        self.0
            .iter()
            .find(|(role, _)| role.namespace == namespace && role.key == key)
            .map(|(_, color)| *color)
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

    /// For persisted preferences, only accept the formats tern writes. A
    /// version 1 theme comes back in version 2's names, which is how tern
    /// saves it next.
    pub fn from_json(value: &Value) -> Result<Self, Error> {
        Self::decode(value, Palette::from_json)
    }

    fn decode(
        value: &Value,
        parse_colors: impl Fn(&Value, Version) -> Result<Palette, Error>,
    ) -> Result<Self, Error> {
        let version = Version::read(value)?;
        let mode = parse_mode(&value["appearance"])?;
        let mut theme = Self::new(mode).named(value["name"].as_str().unwrap_or_default())?;
        theme.set_palette(mode, parse_colors(&value["colors"], version)?);
        if let Some(variants) = value.get("variants") {
            for (key, colors) in variants.as_object().ok_or(Error::Mode)? {
                let variant = parse_mode(&json!(key))?;
                if variant == mode {
                    return Err(Error::Mode);
                }
                theme.set_palette(variant, parse_colors(colors, version)?);
            }
        }
        Ok(theme)
    }

    pub fn to_json(&self) -> Value {
        let mut file = json!({
            "version": VERSION,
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
