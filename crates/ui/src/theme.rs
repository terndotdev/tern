//! tern's light and dark themes, taken from T3 Code's palette, and the few
//! colors that are not theme colors. `docs/ui.md` says which color is for
//! what. This is the only place in the app that writes a color literal.

use gpui_kit::component::{Theme, ThemeRegistry};
use gpui_kit::*;

/// The themes, as gpui-component theme JSON.
const THEMES: &str = include_str!("../themes/tern.json");
const LIGHT: &str = "tern Light";
const DARK: &str = "tern Dark";

/// Makes tern's themes the ones gpui-component applies for light and dark.
/// Call before changing the theme mode, which loads them.
pub fn install(cx: &mut App) {
    let registry = ThemeRegistry::global_mut(cx);
    if !registry.themes().contains_key(LIGHT)
        && let Err(error) = registry.load_themes_from_str(THEMES)
    {
        // The JSON is part of the binary, so this only fails while it is edited.
        debug_assert!(false, "tern's themes do not parse: {error}");
        return;
    }
    let themes = ThemeRegistry::global(cx).themes();
    let (Some(light), Some(dark)) = (themes.get(LIGHT).cloned(), themes.get(DARK).cloned()) else {
        return;
    };
    let theme = Theme::global_mut(cx);
    theme.light_theme = light;
    theme.dark_theme = dark;
}

/// The mark of Claude, in Anthropic's orange, which no theme color stands
/// for.
pub fn claude_mark() -> Hsla {
    rgb(0xd97757).into()
}

/// The mark of Google's Gemini, in Google's blue, which no theme color
/// stands for.
pub fn google_mark() -> Hsla {
    rgb(0x4285f4).into()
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

/// The shadow under a hover card, upstream's `shadow-black/25`, in either
/// theme.
pub fn hover_card_shadow() -> Hsla {
    black().opacity(0.25)
}

/// The image viewer's colors. Upstream draws an image larger on black,
/// with white controls, in either theme, so none of them is a theme color.
pub struct Media {
    /// Behind the image, `bg-black/75`.
    pub backdrop: Hsla,
    /// The caption under the image, `text-white/80`.
    pub caption: Hsla,
    /// The arrows' icons, `text-white/90`, and white on hover.
    pub control: Hsla,
    pub control_hover: Hsla,
    /// The arrows' fill on hover, `bg-white/10`.
    pub control_hover_fill: Hsla,
    /// The close button, `bg-black/65` and `bg-black/80` on hover, with a
    /// `ring-white/20`.
    pub close_fill: Hsla,
    pub close_hover_fill: Hsla,
    pub close_ring: Hsla,
    /// The box that says an image did not load, `bg-black`.
    pub failure_fill: Hsla,
}

pub fn media() -> Media {
    Media {
        backdrop: black().opacity(0.75),
        caption: white().opacity(0.8),
        control: white().opacity(0.9),
        control_hover: white(),
        control_hover_fill: white().opacity(0.1),
        close_fill: black().opacity(0.65),
        close_hover_fill: black().opacity(0.8),
        close_ring: white().opacity(0.2),
        failure_fill: black(),
    }
}

/// The fill of the user's message, T3 Code's `--message-surface`: a step
/// past `accent`, so a user turn stands off the page. gpui-component has no
/// theme color for it, so each theme in `tern.json` keeps it under
/// `surfaces`.
pub fn message_surface(dark: bool) -> Hsla {
    static SURFACES: std::sync::LazyLock<[Hsla; 2]> = std::sync::LazyLock::new(|| {
        [
            read_surface(LIGHT, "message"),
            read_surface(DARK, "message"),
        ]
    });
    SURFACES[usize::from(dark)]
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

pub fn find_match(dark: bool) -> FindMatch {
    static MATCHES: std::sync::LazyLock<[FindMatch; 2]> = std::sync::LazyLock::new(|| {
        [LIGHT, DARK].map(|theme| FindMatch {
            fill: read_surface(theme, "find_match"),
            text: read_surface(theme, "find_match_text"),
            active_fill: read_surface(theme, "find_match_active"),
            active_text: read_surface(theme, "find_match_active_text"),
        })
    });
    MATCHES[usize::from(dark)]
}

fn read_surface(theme: &str, name: &str) -> Hsla {
    let parsed = theme_entry(theme)["surfaces"][name]
        .as_str()
        .and_then(parse_hex);
    // The JSON is part of the binary, so this only fails while it is edited.
    debug_assert!(parsed.is_some(), "{theme} has no surface {name}");
    let [r, g, b] = parsed.unwrap_or_default();
    rgb(u32::from_be_bytes([0, r, g, b])).into()
}

/// The object of `theme` in `tern.json`, or null.
fn theme_entry(theme: &str) -> serde_json::Value {
    let json: serde_json::Value = serde_json::from_str(THEMES).unwrap_or_default();
    json["themes"]
        .as_array()
        .and_then(|themes| themes.iter().find(|entry| entry["name"] == theme))
        .cloned()
        .unwrap_or_default()
}

/// The 16 standard terminal colors of the light or dark theme, from the
/// `terminal` object of each theme in `tern.json`, in the order black, red,
/// green, yellow, blue, magenta, cyan, white, then the bright ones.
pub fn terminal_ansi(dark: bool) -> Ansi {
    static PALETTES: std::sync::LazyLock<[Ansi; 2]> =
        std::sync::LazyLock::new(|| [read_ansi(LIGHT), read_ansi(DARK)]);
    PALETTES[usize::from(dark)]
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

fn read_ansi(theme: &str) -> Ansi {
    let colors = theme_entry(theme)["terminal"].clone();
    ANSI_NAMES.map(|name| {
        let parsed = colors[name].as_str().and_then(parse_hex);
        // The JSON is part of the binary, so this only fails while it is edited.
        debug_assert!(parsed.is_some(), "{theme} has no terminal color {name}");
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
