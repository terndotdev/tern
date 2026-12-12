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

/// A GitHub label's name on its solid color in light: white on a dark
/// label, black on a light one, as GitHub writes it whatever the theme.
pub fn label_ink(on_dark: bool) -> Hsla {
    if on_dark { white() } else { black() }
}

/// What dims the window behind the Usage page, upstream's modal backdrop
/// (`bg-black/32`), in either theme.
pub fn modal_backdrop() -> Hsla {
    black().opacity(0.32)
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
fn theme_entry(theme: &str) -> &'static serde_json::Value {
    static THEMES_JSON: std::sync::LazyLock<serde_json::Value> =
        std::sync::LazyLock::new(|| serde_json::from_str(THEMES).expect("built-in themes parse"));
    THEMES_JSON["themes"]
        .as_array()
        .and_then(|themes| themes.iter().find(|entry| entry["name"] == theme))
        .expect("built-in appearance is present")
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
