use serde_json::Value;

use super::{Color, CustomTheme, Error, Palette, ThemeMode, Version, role};

pub const MAX_THEME_BYTES: usize = 256 * 1024;

/// Web palette roles that have a corresponding native token, which a version
/// 1 file may use. Empty targets are roles for parts of the web UI with no
/// independent native equivalent.
const WEB_ROLES: &[(&str, &str, &str)] = &[
    ("canvas", "canvas", "ui.background"),
    ("chrome", "chrome", "ui.title_bar.background"),
    ("toolbar", "toolbar", ""),
    ("toolbarForeground", "toolbar-foreground", ""),
    ("toolbarBorder", "toolbar-border", "ui.title_bar.border"),
    ("toolbarControl", "toolbar-control", ""),
    ("toolbarControlForeground", "toolbar-control-foreground", ""),
    ("toolbarControlHover", "toolbar-control-hover", ""),
    ("surface", "surface", "ui.list.background"),
    ("surfaceRaised", "surface-raised", "ui.group_box.background"),
    ("surfaceOverlay", "surface-overlay", "ui.popover.background"),
    ("text", "text", "ui.foreground"),
    ("textMuted", "text-muted", "ui.muted.foreground"),
    ("border", "border", "ui.border"),
    ("input", "input", "ui.input.border"),
    ("focus", "focus", "ui.ring"),
    ("accent", "accent", "ui.primary.background"),
    (
        "accentForeground",
        "accent-foreground",
        "ui.primary.foreground",
    ),
    ("secondary", "secondary", "ui.secondary.background"),
    (
        "secondaryForeground",
        "secondary-foreground",
        "ui.secondary.foreground",
    ),
    ("muted", "muted", "ui.muted.background"),
    ("mutedForeground", "muted-foreground", "ui.muted.foreground"),
    ("placeholder", "placeholder", ""),
    ("secondaryLabel", "secondary-label", ""),
    ("iconMuted", "icon-muted", ""),
    ("error", "error", "ui.danger.background"),
    (
        "errorForeground",
        "error-foreground",
        "ui.danger.foreground",
    ),
    ("errorSurface", "error-surface", ""),
    ("warning", "warning", "ui.warning.background"),
    (
        "warningForeground",
        "warning-foreground",
        "ui.warning.foreground",
    ),
    ("warningSurface", "warning-surface", ""),
    ("update", "update", "ui.info.background"),
    (
        "updateForeground",
        "update-foreground",
        "ui.info.foreground",
    ),
    ("updateSurface", "update-surface", ""),
    ("accentSurface", "accent-surface", "ui.accent.background"),
    (
        "accentSurfaceForeground",
        "accent-surface-foreground",
        "ui.accent.foreground",
    ),
    ("messageSurface", "message-surface", "surface.message"),
    ("messageForeground", "message-foreground", ""),
    ("messageAction", "message-action", ""),
    ("messageActionForeground", "message-action-foreground", ""),
    ("messageActionHover", "message-action-hover", ""),
    ("codeBackground", "code-background", "editor.background"),
    ("codeForeground", "code-foreground", "editor.foreground"),
    (
        "searchMatchBackground",
        "search-match-background",
        "surface.find_match",
    ),
    (
        "searchMatchForeground",
        "search-match-foreground",
        "surface.find_match_text",
    ),
    (
        "searchMatchActiveBackground",
        "search-match-active-background",
        "surface.find_match_active",
    ),
    (
        "searchMatchActiveForeground",
        "search-match-active-foreground",
        "surface.find_match_active_text",
    ),
    ("sidebar", "sidebar", "ui.sidebar.background"),
    (
        "sidebarForeground",
        "sidebar-foreground",
        "ui.sidebar.foreground",
    ),
    ("sidebarMutedForeground", "sidebar-muted-foreground", ""),
    ("sidebarControlSurface", "sidebar-control-surface", ""),
    (
        "sidebarRowHover",
        "sidebar-row-hover",
        "ui.sidebar.accent.background",
    ),
    ("sidebarRowActive", "sidebar-row-active", ""),
    (
        "sidebarRowSelected",
        "sidebar-row-selected",
        "ui.list.active.background",
    ),
    ("sidebarBorder", "sidebar-border", "ui.sidebar.border"),
    ("terminalBackground", "terminal-background", ""),
    ("terminalForeground", "terminal-foreground", ""),
    ("terminalCursor", "terminal-cursor", "ui.caret"),
    (
        "terminalSelection",
        "terminal-selection-background",
        "ui.selection.background",
    ),
    (
        "terminalScrollbar",
        "terminal-scrollbar",
        "ui.scrollbar.thumb.background",
    ),
    (
        "terminalScrollbarHover",
        "terminal-scrollbar-hover",
        "ui.scrollbar.thumb.hover.background",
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

fn import_colors(value: &Value, version: Version) -> Result<Palette, Error> {
    let mut palette = Palette::default();
    let colors = value.as_object().ok_or(Error::Colors)?;
    let parse = |key: &str, value: &Value| {
        value
            .as_str()
            .and_then(literal)
            .ok_or_else(|| Error::Color(key.chars().take(80).collect()))
    };
    // Use native keys last when a file mixes the two forms.
    let web =
        |key: &str| version == Version::One && WEB_ROLES.iter().any(|(name, _, _)| *name == key);
    if version == Version::One {
        for (key, _, token) in WEB_ROLES {
            if let Some(value) = colors.get(*key) {
                let color = parse(key, value)?;
                if let Some(role) = role(token) {
                    palette.set(role, color)?;
                }
            }
        }
    }
    for (key, value) in colors {
        match version.role(key) {
            Some(Some(role)) => palette.set(role, parse(key, value)?)?,
            // A retired role still has to be a color, so a typo in it shows.
            Some(None) => {
                parse(key, value)?;
            }
            None if web(key) => {}
            None => return Err(Error::Role(key.chars().take(80).collect())),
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
    ("editor.foreground", "ui.foreground"),
    ("editorWidget.background", "ui.popover.background"),
    ("editorWidget.foreground", "ui.popover.foreground"),
    ("sideBar.background", "ui.sidebar.background"),
    ("sideBar.foreground", "ui.sidebar.foreground"),
    ("sideBar.border", "ui.sidebar.border"),
    ("titleBar.activeBackground", "ui.title_bar.background"),
    ("titleBar.border", "ui.title_bar.border"),
    ("activityBarBadge.background", "ui.primary.background"),
    ("activityBarBadge.foreground", "ui.primary.foreground"),
    ("focusBorder", "ui.ring"),
    ("input.border", "ui.input.border"),
    ("descriptionForeground", "ui.muted.foreground"),
    ("list.hoverBackground", "ui.list.hover.background"),
    (
        "list.activeSelectionBackground",
        "ui.list.active.background",
    ),
    ("textLink.foreground", "ui.link"),
    ("errorForeground", "ui.danger.background"),
    ("editor.selectionBackground", "ui.selection.background"),
    ("editor.findMatchBackground", "surface.find_match_active"),
    ("editor.findMatchHighlightBackground", "surface.find_match"),
    ("terminalCursor.foreground", "ui.caret"),
    ("editor.background", "editor.background"),
    ("editor.foreground", "editor.foreground"),
    (
        "editor.lineHighlightBackground",
        "editor.active_line.background",
    ),
    ("editorLineNumber.foreground", "editor.line_number"),
    (
        "editorLineNumber.activeForeground",
        "editor.active_line_number",
    ),
    ("editorWhitespace.foreground", "editor.invisible"),
    ("editorGutter.addedBackground", "editor.created"),
    ("editorGutter.modifiedBackground", "editor.modified"),
    ("editorGutter.deletedBackground", "editor.deleted"),
];

/// The TextMate scope that stands for each syntax role. A VS Code theme's
/// `tokenColors` color the role as VS Code would color a token of that scope.
const TOKEN_SCOPES: &[(&str, &str)] = &[
    ("syntax.attribute", "entity.other.attribute-name"),
    ("syntax.boolean", "constant.language.boolean"),
    ("syntax.comment", "comment"),
    ("syntax.constant", "constant.other"),
    ("syntax.constructor", "entity.name.type.class"),
    ("syntax.enum", "entity.name.type.enum"),
    ("syntax.function", "entity.name.function"),
    ("syntax.keyword", "keyword.control"),
    ("syntax.label", "entity.name.label"),
    ("syntax.link_text", "string.other.link"),
    ("syntax.link_uri", "markup.underline.link"),
    ("syntax.number", "constant.numeric"),
    ("syntax.operator", "keyword.operator"),
    ("syntax.preproc", "meta.preprocessor"),
    ("syntax.property", "variable.other.property"),
    ("syntax.punctuation", "punctuation"),
    ("syntax.punctuation.bracket", "punctuation.section"),
    ("syntax.punctuation.delimiter", "punctuation.separator"),
    (
        "syntax.punctuation.list_marker",
        "punctuation.definition.list",
    ),
    (
        "syntax.punctuation.special",
        "punctuation.definition.template-expression",
    ),
    ("syntax.string", "string"),
    ("syntax.string.escape", "constant.character.escape"),
    ("syntax.string.regex", "string.regexp"),
    ("syntax.string.special.symbol", "constant.other.symbol"),
    ("syntax.tag", "entity.name.tag"),
    ("syntax.text.code.span", "markup.inline.raw"),
    ("syntax.title", "markup.heading"),
    ("syntax.type", "entity.name.type"),
    ("syntax.variable", "variable"),
    ("syntax.variable.special", "variable.language"),
    ("syntax.variant", "variable.other.enummember"),
];

/// The foreground VS Code gives a token of `scope`: from the rule with the
/// most specific selector that matches it, the later one of two as specific.
/// Selectors that need a parent scope or exclude one are left out, since a
/// role has no parent to match them against. Colors VS Code would ignore are
/// ignored too.
fn token_color(rules: &[Value], scope: &str) -> Option<Color> {
    let mut best: Option<(usize, Color)> = None;
    for rule in rules {
        let Some(color) = rule["settings"]["foreground"].as_str().and_then(literal) else {
            continue;
        };
        let selectors: Vec<&str> = match &rule["scope"] {
            Value::String(scopes) => scopes.split(',').collect(),
            Value::Array(scopes) => scopes
                .iter()
                .filter_map(Value::as_str)
                .flat_map(|scopes| scopes.split(','))
                .collect(),
            _ => continue,
        };
        for selector in selectors.into_iter().map(str::trim) {
            let matches = !selector.is_empty()
                && !selector.contains(char::is_whitespace)
                && scope
                    .strip_prefix(selector)
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with('.'));
            if matches && best.is_none_or(|(length, _)| selector.len() >= length) {
                best = Some((selector.len(), color));
            }
        }
    }
    best.map(|(_, color)| color)
}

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
    let native = |token: &str| role(token).ok_or_else(|| Error::Role(token.to_owned()));
    palette.set(native("ui.background")?, canvas)?;
    for (source, target) in VSCODE_ROLES {
        if colors.get(*source).is_some() {
            let color = read(source).ok_or_else(|| Error::Color((*source).into()))?;
            palette.set(native(target)?, color)?;
        }
    }
    if let Some(rules) = value["tokenColors"].as_array() {
        for (target, scope) in TOKEN_SCOPES {
            if let Some(color) = token_color(rules, scope) {
                palette.set(native(target)?, color)?;
            }
        }
    }
    for (index, name) in super::super::ANSI_NAMES.into_iter().enumerate() {
        let suffix = name.strip_prefix("bright_").unwrap_or(name);
        let mut label = suffix.to_owned();
        label
            .get_mut(..1)
            .ok_or_else(|| Error::Role(name.into()))?
            .make_ascii_uppercase();
        let brightness = if index < 8 { "" } else { "Bright" };
        let source = format!("terminal.ansi{brightness}{label}");
        if colors.get(&source).is_some() {
            let color = read(&source).ok_or_else(|| Error::Color(source.clone()))?;
            palette.set(native(&format!("terminal.{name}"))?, color)?;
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
