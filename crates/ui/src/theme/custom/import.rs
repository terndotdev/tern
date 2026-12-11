use serde_json::Value;

use super::{Color, CustomTheme, Error, Palette, Role, ThemeMode, role};

pub const MAX_THEME_BYTES: usize = 256 * 1024;

/// Web palette roles that have a corresponding native token. Empty targets
/// are roles for parts of the web UI with no independent native equivalent.
const WEB_ROLES: &[(&str, &str, &str)] = &[
    ("canvas", "canvas", "background"),
    ("chrome", "chrome", "title_bar.background"),
    ("toolbar", "toolbar", ""),
    ("toolbarForeground", "toolbar-foreground", ""),
    ("toolbarBorder", "toolbar-border", "title_bar.border"),
    ("toolbarControl", "toolbar-control", ""),
    ("toolbarControlForeground", "toolbar-control-foreground", ""),
    ("toolbarControlHover", "toolbar-control-hover", ""),
    ("surface", "surface", "list.background"),
    ("surfaceRaised", "surface-raised", "group_box.background"),
    ("surfaceOverlay", "surface-overlay", "popover.background"),
    ("text", "text", "foreground"),
    ("textMuted", "text-muted", "muted.foreground"),
    ("border", "border", "border"),
    ("input", "input", "input.border"),
    ("focus", "focus", "ring"),
    ("accent", "accent", "primary.background"),
    (
        "accentForeground",
        "accent-foreground",
        "primary.foreground",
    ),
    ("secondary", "secondary", "secondary.background"),
    (
        "secondaryForeground",
        "secondary-foreground",
        "secondary.foreground",
    ),
    ("muted", "muted", "muted.background"),
    ("mutedForeground", "muted-foreground", "muted.foreground"),
    ("placeholder", "placeholder", ""),
    ("secondaryLabel", "secondary-label", ""),
    ("iconMuted", "icon-muted", ""),
    ("error", "error", "danger.background"),
    ("errorForeground", "error-foreground", "danger.foreground"),
    ("errorSurface", "error-surface", ""),
    ("warning", "warning", "warning.background"),
    (
        "warningForeground",
        "warning-foreground",
        "warning.foreground",
    ),
    ("warningSurface", "warning-surface", ""),
    ("update", "update", "info.background"),
    ("updateForeground", "update-foreground", "info.foreground"),
    ("updateSurface", "update-surface", ""),
    ("accentSurface", "accent-surface", "accent.background"),
    (
        "accentSurfaceForeground",
        "accent-surface-foreground",
        "accent.foreground",
    ),
    ("messageSurface", "message-surface", "surfaces.message"),
    ("messageForeground", "message-foreground", ""),
    ("messageAction", "message-action", ""),
    ("messageActionForeground", "message-action-foreground", ""),
    ("messageActionHover", "message-action-hover", ""),
    (
        "codeBackground",
        "code-background",
        "highlight.editor.background",
    ),
    (
        "codeForeground",
        "code-foreground",
        "highlight.editor.foreground",
    ),
    (
        "searchMatchBackground",
        "search-match-background",
        "surfaces.find_match",
    ),
    (
        "searchMatchForeground",
        "search-match-foreground",
        "surfaces.find_match_text",
    ),
    (
        "searchMatchActiveBackground",
        "search-match-active-background",
        "surfaces.find_match_active",
    ),
    (
        "searchMatchActiveForeground",
        "search-match-active-foreground",
        "surfaces.find_match_active_text",
    ),
    ("sidebar", "sidebar", "sidebar.background"),
    (
        "sidebarForeground",
        "sidebar-foreground",
        "sidebar.foreground",
    ),
    ("sidebarMutedForeground", "sidebar-muted-foreground", ""),
    ("sidebarControlSurface", "sidebar-control-surface", ""),
    (
        "sidebarRowHover",
        "sidebar-row-hover",
        "sidebar.accent.background",
    ),
    ("sidebarRowActive", "sidebar-row-active", ""),
    (
        "sidebarRowSelected",
        "sidebar-row-selected",
        "list.active.background",
    ),
    ("sidebarBorder", "sidebar-border", "sidebar.border"),
    ("terminalBackground", "terminal-background", ""),
    ("terminalForeground", "terminal-foreground", ""),
    ("terminalCursor", "terminal-cursor", "caret"),
    (
        "terminalSelection",
        "terminal-selection-background",
        "selection.background",
    ),
    (
        "terminalScrollbar",
        "terminal-scrollbar",
        "scrollbar.thumb.background",
    ),
    (
        "terminalScrollbarHover",
        "terminal-scrollbar-hover",
        "scrollbar.thumb.hover.background",
    ),
];

pub(super) fn css_alias(key: &str) -> Option<&'static str> {
    let key = key.strip_prefix("app-theme-")?;
    WEB_ROLES
        .iter()
        .find(|(_, var, token)| *var == key && !token.is_empty())
        .map(|(_, _, token)| *token)
}

pub fn import_theme(text: &str) -> Result<CustomTheme, Error> {
    if text.len() > MAX_THEME_BYTES {
        return Err(Error::TooLarge);
    }
    let text = text.trim_start_matches('\u{feff}');
    let value = serde_json::from_str::<Value>(text)
        .or_else(|_| serde_json::from_slice(&jsonc(text)))
        .map_err(|_| Error::Json)?;
    if !value.is_object() {
        return Err(Error::Json);
    }
    if value.get("version").is_none()
        && (value["colors"].is_object() || value["tokenColors"].is_array())
        && value.get("appearance").is_none()
    {
        return from_vscode(&value);
    }
    let mut theme = CustomTheme::decode(&value, import_colors)?;
    if let Some(css) = value.get("css") {
        let extra = Palette::from_declarations(css.as_str().ok_or(Error::Css)?)?;
        for palette in theme.palettes.values_mut() {
            palette.0.extend(extra.0.clone());
        }
    }
    Ok(theme)
}

fn import_colors(value: &Value) -> Result<Palette, Error> {
    let mut palette = Palette::default();
    let colors = value.as_object().ok_or(Error::Colors)?;
    let parse = |key: &str, value: &Value| {
        value
            .as_str()
            .and_then(literal)
            .ok_or_else(|| Error::Color(key.chars().take(80).collect()))
    };
    // Use native keys last when a file mixes the two forms.
    for (key, _, token) in WEB_ROLES {
        if *key != *token
            && let Some(value) = colors.get(*key)
        {
            let color = parse(key, value)?;
            if let Some(role) = role(token) {
                palette.set(role, color)?;
            }
        }
    }
    for (key, value) in colors {
        if let Some(role) = role(key) {
            palette.set(role, parse(key, value)?)?;
        } else if !WEB_ROLES.iter().any(|(name, _, _)| name == key) {
            return Err(Error::Role(key.chars().take(80).collect()));
        }
    }
    if palette.0.is_empty() {
        return Err(Error::Colors);
    }
    Ok(palette)
}

pub(super) fn literal(value: &str) -> Option<Color> {
    Color::parse(value).or_else(|| {
        // The pinned web exporter writes OKLCH for all palette colors.
        let inner = value.trim().strip_prefix("oklch(")?.strip_suffix(')')?;
        let (channels, alpha) = inner.split_once('/').unwrap_or((inner, "1"));
        let mut channels = channels.split_whitespace();
        let l = fraction(channels.next()?)?;
        let c = number(channels.next()?)?;
        let h = number(channels.next()?.trim_end_matches("deg"))?
            .rem_euclid(360.)
            .to_radians();
        let alpha = fraction(alpha.trim())?;
        if channels.next().is_some() || !(0. ..=1.).contains(&l) || !(0. ..=1.).contains(&c) {
            return None;
        }
        let (a, b) = (c * h.cos(), c * h.sin());
        // OKLab to linear sRGB, then encode the channels and clip to the
        // native sRGB gamut.
        let x = (l + 0.3963377774 * a + 0.2158037573 * b).powi(3);
        let y = (l - 0.1055613458 * a - 0.0638541728 * b).powi(3);
        let z = (l - 0.0894841775 * a - 1.2914855480 * b).powi(3);
        let encode = |v: f64| {
            let v = v.clamp(0., 1.);
            byte(if v <= 0.0031308 {
                12.92 * v
            } else {
                1.055 * v.powf(1. / 2.4) - 0.055
            })
        };
        Some(Color(u32::from_be_bytes([
            encode(4.0767416621 * x - 3.3077115913 * y + 0.2309699292 * z),
            encode(-1.2684380046 * x + 2.6097574011 * y - 0.3413193965 * z),
            encode(-0.0041960863 * x - 0.7034186147 * y + 1.7076147010 * z),
            byte(alpha),
        ])))
    })
}

fn number(value: &str) -> Option<f64> {
    value
        .parse::<f64>()
        .ok()
        .filter(|number| number.is_finite())
}

fn fraction(value: &str) -> Option<f64> {
    value
        .strip_suffix('%')
        .map_or_else(|| number(value), |value| Some(number(value)? / 100.))
        .filter(|value| (0. ..=1.).contains(value))
}

fn byte(value: f64) -> u8 {
    (value * 255.).round() as u8
}

const VSCODE_ROLES: &[(&str, &str)] = &[
    ("editor.foreground", "foreground"),
    ("editorWidget.background", "popover.background"),
    ("editorWidget.foreground", "popover.foreground"),
    ("sideBar.background", "sidebar.background"),
    ("sideBar.foreground", "sidebar.foreground"),
    ("sideBar.border", "sidebar.border"),
    ("titleBar.activeBackground", "title_bar.background"),
    ("titleBar.border", "title_bar.border"),
    ("activityBarBadge.background", "primary.background"),
    ("activityBarBadge.foreground", "primary.foreground"),
    ("focusBorder", "ring"),
    ("input.border", "input.border"),
    ("descriptionForeground", "muted.foreground"),
    ("list.hoverBackground", "list.hover.background"),
    ("list.activeSelectionBackground", "list.active.background"),
    ("textLink.foreground", "link"),
    ("errorForeground", "danger.background"),
    ("editor.selectionBackground", "selection.background"),
    ("editor.findMatchBackground", "surfaces.find_match_active"),
    ("editor.findMatchHighlightBackground", "surfaces.find_match"),
    ("terminalCursor.foreground", "caret"),
];

fn from_vscode(value: &Value) -> Result<CustomTheme, Error> {
    let colors = &value["colors"];
    let read = |key: &str| colors.get(key).and_then(Value::as_str).and_then(literal);
    let canvas = read("editor.background")
        .or_else(|| read("editorPane.background"))
        .filter(|color| color.opaque())
        .ok_or(Error::VsCodeBackground)?;
    let mode = match value["type"].as_str() {
        Some("light" | "hc-light") => ThemeMode::Light,
        Some("dark" | "hc-black") => ThemeMode::Dark,
        _ => {
            let [r, g, b] = canvas.rgb().map(|n| {
                let n = f64::from(n) / 255.;
                if n <= 0.04045 {
                    n / 12.92
                } else {
                    ((n + 0.055) / 1.055).powf(2.4)
                }
            });
            if 0.2126 * r + 0.7152 * g + 0.0722 * b < 0.179 {
                ThemeMode::Dark
            } else {
                ThemeMode::Light
            }
        }
    };
    let name = [value["displayName"].as_str(), value["name"].as_str()]
        .into_iter()
        .flatten()
        .find(|name| !name.trim().is_empty())
        .unwrap_or("VS Code theme")
        .chars()
        .take(48)
        .collect::<String>();
    let mut theme = CustomTheme::new(mode).named(&name)?;
    let mut palette = Palette::default();
    palette.set(role("background").expect("canvas token"), canvas)?;
    for (source, target) in VSCODE_ROLES {
        if colors.get(*source).is_some() {
            let color = read(source).ok_or_else(|| Error::Color((*source).into()))?;
            palette.set(role(target).expect("native equivalent"), color)?;
        }
    }
    for (index, name) in super::super::ANSI_NAMES.into_iter().enumerate() {
        let suffix = name.strip_prefix("bright_").unwrap_or(name);
        let mut chars = suffix.chars();
        let label = format!(
            "{}{}",
            chars.next().unwrap().to_ascii_uppercase(),
            chars.as_str()
        );
        let brightness = if index < 8 { "" } else { "Bright" };
        let source = format!("terminal.ansi{brightness}{label}");
        if colors.get(&source).is_some() {
            let color = read(&source).ok_or_else(|| Error::Color(source.clone()))?;
            let role = Role {
                group: "terminal",
                key: name,
            };
            palette.set(role, color)?;
        }
    }
    theme.set_palette(mode, palette);
    Ok(theme)
}

/// VS Code theme files accept comments and trailing commas. Keep the lexer
/// inside strings untouched, including escaped quotes and comment markers.
fn jsonc(text: &str) -> Vec<u8> {
    let input = text.as_bytes();
    let mut output = Vec::with_capacity(input.len());
    let mut at = 0;
    let mut comma = None;
    while let Some(&byte) = input.get(at) {
        match (byte, input.get(at + 1)) {
            (b'/', Some(b'/')) => {
                at += input[at..]
                    .iter()
                    .position(|b| *b == b'\n')
                    .unwrap_or(input.len() - at);
                output.push(b' ');
                continue;
            }
            (b'/', Some(b'*')) => {
                let Some(end) = input[at + 2..].windows(2).position(|w| w == b"*/") else {
                    return input.to_vec();
                };
                at += end + 4;
                output.push(b' ');
                continue;
            }
            (b'"', _) => {
                let begin = at;
                at += 1;
                while let Some(&byte) = input.get(at) {
                    at += 1;
                    if byte == b'\\' && at < input.len() {
                        at += 1;
                    } else if byte == b'"' {
                        break;
                    }
                }
                output.extend_from_slice(&input[begin..at]);
                comma = None;
                continue;
            }
            (b',', _) => comma = Some(output.len()),
            (b'}' | b']', _) => {
                if let Some(position) = comma.take() {
                    output[position] = b' ';
                }
            }
            (byte, _) if !byte.is_ascii_whitespace() => comma = None,
            _ => {}
        }
        output.push(byte);
        at += 1;
    }
    output
}
