//! tern's light and dark themes, taken from T3 Code's palette, and the few
//! colors that are not theme colors. `docs/ui.md` says which color is for
//! what. This is the only place in the app that writes a color literal.

pub mod custom;

use gpui_kit::component::{ActiveTheme as _, Theme, ThemeMode, ThemeRegistry};
use std::rc::Rc;

use custom::Palette;
use gpui_kit::*;

/// The themes, as gpui-component theme JSON.
const THEMES: &str = include_str!("../themes/tern.json");
const LIGHT: BundledTheme = BundledTheme::Light;
const DARK: BundledTheme = BundledTheme::Dark;

#[derive(Clone, Copy)]
enum BundledTheme {
    Light,
    Dark,
}

impl BundledTheme {
    fn name(self) -> &'static str {
        match self {
            Self::Light => "tern Light",
            Self::Dark => "tern Dark",
        }
    }
}

/// Makes tern's themes the ones gpui-component applies for light and dark.
/// Call before changing the theme mode, which loads them.
///
/// The registry is written only the first time. gpui-component reloads the
/// active theme from its file whenever the registry is written, a moment
/// later, which would put back the file's colors over what tern set after
/// it, such as the dialog backdrop.
pub fn install(cx: &mut App) {
    if !ThemeRegistry::global(cx)
        .themes()
        .contains_key(LIGHT.name())
        && let Err(error) = ThemeRegistry::global_mut(cx).load_themes_from_str(THEMES)
    {
        // The JSON is part of the binary, so this only fails while it is edited.
        debug_assert!(false, "tern's themes do not parse: {error}");
        return;
    }
    let themes = ThemeRegistry::global(cx).themes();
    let (Some(light), Some(dark)) = (
        themes.get(LIGHT.name()).cloned(),
        themes.get(DARK.name()).cloned(),
    ) else {
        return;
    };
    let theme = Theme::global_mut(cx);
    theme.light_theme = light;
    theme.dark_theme = dark;
}

#[derive(Default)]
struct Extras(Option<Rc<Palette>>);

impl Global for Extras {}

/// Installs the resolved pair before reloading the current appearance. Keep
/// previews out of the theme registry so they cannot outlive the editor.
pub fn apply_palettes(
    light: Option<(&str, &Palette)>,
    dark: Option<(&str, &Palette)>,
    mode: ThemeMode,
    cx: &mut App,
) {
    install(cx);
    if let Some((name, palette)) = light {
        Theme::global_mut(cx).light_theme = palette.config(ThemeMode::Light, name);
    }
    if let Some((name, palette)) = dark {
        Theme::global_mut(cx).dark_theme = palette.config(ThemeMode::Dark, name);
    }
    let current = if mode.is_dark() { dark } else { light };
    cx.set_global(Extras(current.map(|(_, palette)| Rc::new(palette.clone()))));
    Theme::change(mode, None, cx);
}

pub(crate) fn has_custom_overlay(cx: &App) -> bool {
    cx.try_global::<Extras>()
        .and_then(|extras| extras.0.as_ref())
        .is_some_and(|palette| palette.has("overlay"))
}

fn extra(cx: &App, group: &str, key: &str) -> Option<custom::Color> {
    cx.try_global::<Extras>()?.0.as_ref()?.extra(group, key)
}

/// The mark of Claude, in Anthropic's orange, which no theme color stands
/// for.
pub fn claude_mark() -> Hsla {
    rgb(0xd97757).into()
}

/// A device's screen before its first frame arrives: black, as a screen that
/// is off, in either theme.
pub fn device_screen_off() -> Hsla {
    black()
}

/// The metal of a device's body drawn around its screen, as upstream's 3D
/// phone has it (`phoneScene.ts`), in either theme.
pub fn device_metal() -> Hsla {
    rgb(0xb5bcc7).into()
}

/// The glass of a device's face around its screen, as upstream's 3D phone
/// has it, in either theme.
pub fn device_glass() -> Hsla {
    rgb(0x141820).into()
}

/// What a GitHub state badge says by its color.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GithubTone {
    Open,
    Done,
    Closed,
    Neutral,
}

/// A GitHub state badge's fill and edge, its `bgColor-*-emphasis` and
/// `borderColor-*-emphasis`, which are GitHub's whatever the theme.
pub fn github_state(tone: GithubTone, dark: bool) -> (Hsla, Hsla) {
    let (fill, edge) = match (tone, dark) {
        (GithubTone::Open, false) => (0x1f883d, 0x1a7f37),
        (GithubTone::Open, true) => (0x238636, 0x238636),
        (GithubTone::Done, false) => (0x8250df, 0x8250df),
        (GithubTone::Done, true) => (0x8957e5, 0x8957e5),
        (GithubTone::Closed, false) => (0xcf222e, 0xcf222e),
        (GithubTone::Closed, true) => (0xda3633, 0xda3633),
        (GithubTone::Neutral, false) => (0x59636e, 0x59636e),
        (GithubTone::Neutral, true) => (0x656c76, 0x656c76),
    };
    (rgb(fill).into(), rgb(edge).into())
}

/// The text and icon on a GitHub state badge, `fgColor-onEmphasis`.
pub fn github_state_ink() -> Hsla {
    white()
}

/// The hairline around a GitHub avatar, `avatar-borderColor`.
pub fn github_avatar_edge(dark: bool) -> Hsla {
    rgba(if dark { 0xffffff26 } else { 0x1f232826 }).into()
}

/// A GitHub label's name on its solid color in light: white on a dark
/// label, black on a light one, as GitHub writes it whatever the theme.
pub fn label_ink(on_dark: bool) -> Hsla {
    if on_dark { white() } else { black() }
}

/// The shadow under a hover card, upstream's `shadow-black/25`, in either
/// theme.
pub fn hover_card_shadow() -> Hsla {
    black().opacity(0.25)
}

/// The fill of the user's message, T3 Code's `--message-surface`: a step
/// past `accent`, so a user turn stands off the page. gpui-component has no
/// theme color for it, so each theme in `tern.json` keeps it under
/// `surfaces`.
pub fn message_surface(cx: &App) -> Hsla {
    if let Some(color) = extra(cx, "surfaces", "message") {
        return color.to_hsla();
    }
    static SURFACES: std::sync::LazyLock<[Hsla; 2]> = std::sync::LazyLock::new(|| {
        [
            read_surface(LIGHT, "message"),
            read_surface(DARK, "message"),
        ]
    });
    SURFACES[usize::from(cx.theme().is_dark())]
}

/// The marks find leaves in the conversation, T3 Code's
/// `--app-theme-search-match-*`: the fill behind every match and the text
/// over it, then the same for the selected match.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FindMatch {
    pub fill: Hsla,
    pub text: Hsla,
    pub active_fill: Hsla,
    pub active_text: Hsla,
}

pub fn find_match(cx: &App) -> FindMatch {
    static MATCHES: std::sync::LazyLock<[FindMatch; 2]> = std::sync::LazyLock::new(|| {
        [LIGHT, DARK].map(|theme| FindMatch {
            fill: read_surface(theme, "find_match"),
            text: read_surface(theme, "find_match_text"),
            active_fill: read_surface(theme, "find_match_active"),
            active_text: read_surface(theme, "find_match_active_text"),
        })
    });
    let base = MATCHES[usize::from(cx.theme().is_dark())];
    let color = |key, base| extra(cx, "surfaces", key).map_or(base, custom::Color::to_hsla);
    FindMatch {
        fill: color("find_match", base.fill),
        text: color("find_match_text", base.text),
        active_fill: color("find_match_active", base.active_fill),
        active_text: color("find_match_active_text", base.active_text),
    }
}

fn read_surface(theme: BundledTheme, name: &str) -> Hsla {
    let parsed = theme_entry(theme)["surfaces"][name]
        .as_str()
        .and_then(parse_hex);
    // The JSON is part of the binary, so this only fails while it is edited.
    debug_assert!(parsed.is_some(), "{} has no surface {name}", theme.name());
    let [r, g, b] = parsed.unwrap_or_default();
    rgb(u32::from_be_bytes([0, r, g, b])).into()
}

/// The named light or dark entry in the bundled theme asset.
fn theme_entry(theme: BundledTheme) -> &'static serde_json::Value {
    static THEMES_JSON: std::sync::LazyLock<serde_json::Value> = std::sync::LazyLock::new(|| {
        #[expect(
            clippy::expect_used,
            reason = "THEMES is the checked-in tern.json, whose JSON syntax is verified by bundled_theme_entries"
        )]
        let json = serde_json::from_str(THEMES).expect("built-in themes parse");
        json
    });
    #[expect(
        clippy::expect_used,
        reason = "BundledTheme::name only returns the two names verified in the embedded themes array by bundled_theme_entries"
    )]
    let entry = THEMES_JSON["themes"]
        .as_array()
        .and_then(|themes| themes.iter().find(|entry| entry["name"] == theme.name()))
        .expect("built-in appearance is present");
    entry
}

/// The 16 standard terminal colors of the light or dark theme, from the
/// `terminal` object of each theme in `tern.json`, in the order black, red,
/// green, yellow, blue, magenta, cyan, white, then the bright ones.
pub fn terminal_ansi(cx: &App) -> Ansi {
    static PALETTES: std::sync::LazyLock<[Ansi; 2]> =
        std::sync::LazyLock::new(|| [read_ansi(LIGHT), read_ansi(DARK)]);
    let mut colors = PALETTES[usize::from(cx.theme().is_dark())];
    for (channel, name) in colors.iter_mut().zip(ANSI_NAMES) {
        if let Some(color) = extra(cx, "terminal", name) {
            *channel = color.rgb();
        }
    }
    colors
}

/// The 16 standard terminal colors, as RGB.
pub type Ansi = [[u8; 3]; 16];

const ANSI_NAMES: [&str; 16] = [
    "black",
    "red",
    "green",
    "yellow",
    "blue",
    "magenta",
    "cyan",
    "white",
    "bright_black",
    "bright_red",
    "bright_green",
    "bright_yellow",
    "bright_blue",
    "bright_magenta",
    "bright_cyan",
    "bright_white",
];

fn read_ansi(theme: BundledTheme) -> Ansi {
    let colors = theme_entry(theme)["terminal"].clone();
    ANSI_NAMES.map(|name| {
        let parsed = colors[name].as_str().and_then(parse_hex);
        // The JSON is part of the binary, so this only fails while it is edited.
        debug_assert!(
            parsed.is_some(),
            "{} has no terminal color {name}",
            theme.name()
        );
        parsed.unwrap_or_default()
    })
}

fn parse_hex(value: &str) -> Option<[u8; 3]> {
    let hex = value.strip_prefix('#')?;
    if hex.len() != 6 {
        return None;
    }
    let channel = |at: usize| u8::from_str_radix(hex.get(at..at + 2)?, 16).ok();
    Some([channel(0)?, channel(2)?, channel(4)?])
}

#[cfg(test)]
mod tests {
    use super::{ANSI_NAMES, DARK, LIGHT, THEMES, parse_hex, read_ansi, read_surface, theme_entry};
    use gpui_kit::component::{ThemeMode, ThemeSet, try_parse_color};

    #[test]
    fn bundled_theme_entries() {
        let json: serde_json::Value = serde_json::from_str(THEMES).unwrap();
        let entries = json["themes"].as_array().unwrap();
        let registry: ThemeSet = serde_json::from_str(THEMES).unwrap();
        for (theme, name, mode) in [
            (LIGHT, "tern Light", ThemeMode::Light),
            (DARK, "tern Dark", ThemeMode::Dark),
        ] {
            assert_eq!(theme.name(), name);
            let mut matching = entries.iter().filter(|entry| entry["name"] == name);
            assert_eq!(theme_entry(theme), matching.next().unwrap());
            assert!(matching.next().is_none(), "duplicate theme {name}");
            assert!(
                registry
                    .themes
                    .iter()
                    .any(|entry| { entry.name.as_ref() == name && entry.mode == mode })
            );
        }
    }

    #[test]
    fn bundled_theme_colors() {
        for theme in [LIGHT, DARK] {
            let entry = theme_entry(theme);
            let hex = |group: &str, key: &str| {
                entry[group][key]
                    .as_str()
                    .unwrap_or_else(|| panic!("{} is missing {group}.{key}", theme.name()))
            };
            for key in [
                "message",
                "find_match",
                "find_match_text",
                "find_match_active",
                "find_match_active_text",
            ] {
                let value = hex("surfaces", key);
                assert!(parse_hex(value).is_some(), "invalid surface {key}: {value}");
                assert_eq!(read_surface(theme, key), try_parse_color(value).unwrap());
            }
            let ansi = ANSI_NAMES.map(|key| {
                let value = hex("terminal", key);
                parse_hex(value).unwrap_or_else(|| panic!("invalid terminal color {key}: {value}"))
            });
            assert_eq!(read_ansi(theme), ansi);
        }
    }
}
