//! A GitHub label as GitHub draws it: a pill in the label's own color, its
//! name in bold, as the user asked, inside a 1px border. Shared by every view that
//! lists GitHub's issues and pull requests.
//!
//! T3 Code draws a label as its small `Badge` (`label` variant): a 4px
//! rectangle with the color faint behind the name and no border. tern draws
//! GitHub's own pill instead, so a label reads as it does on GitHub; the
//! colors follow GitHub's `IssueLabel` rules, ported in [`colors`].

use gpui_kit::component::{ActiveTheme as _, StyledExt as _};
use gpui_kit::*;

use crate::theme;

#[cfg(test)]
mod tests;

/// How tall a pill is, its border included.
const HEIGHT: f32 = 16.;
/// The room on either side of the name, GitHub's `padding: 0 7px` scaled to
/// the smaller pill.
const PADDING: f32 = 6.;
/// The widest a pill grows before its name is cut, upstream's `max-w-40`.
const MAX_WIDTH: f32 = 160.;

/// Under this perceived lightness a label is dark: in light it takes white
/// text, GitHub's `--lightness-threshold` of `0.453`.
const LIGHT_THRESHOLD: f32 = 0.453;
/// The same in dark, `0.6`: a label darker than this is lifted.
const DARK_THRESHOLD: f32 = 0.6;
/// Over this lightness a label in light is nearly the page, so its border
/// shows, GitHub's `--border-threshold`.
const BORDER_THRESHOLD: f32 = 0.96;
/// In dark the label's color behind its name and in its border.
const DARK_BACKGROUND_ALPHA: f32 = 0.18;
const DARK_BORDER_ALPHA: f32 = 0.3;

/// A label's colors: its fill, its name and its border.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Colors {
    pub background: Hsla,
    pub foreground: Hsla,
    pub border: Hsla,
}

/// The color GitHub gives a label, six hex digits with or without `#`.
/// Anything else, a short or long code, a name, or other characters, is no
/// color.
pub fn parse_hex(hex: &str) -> Option<Rgba> {
    let hex = hex.trim();
    let hex = hex.strip_prefix('#').unwrap_or(hex);
    if hex.len() != 6 || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let value = u32::from_str_radix(hex, 16).ok()?;
    let channel = |shift: u32| ((value >> shift) & 0xff) as f32 / 255.;
    Some(Rgba {
        r: channel(16),
        g: channel(8),
        b: channel(0),
        a: 1.,
    })
}

/// How light `color` looks, from 0 for black to 1 for white, as GitHub
/// weighs it: the Rec. 709 luma of its sRGB channels.
pub fn perceived_lightness(color: Rgba) -> f32 {
    color.r * 0.2126 + color.g * 0.7152 + color.b * 0.0722
}

/// A label's colors in light or `dark`, as GitHub's `IssueLabel` works them
/// out from `color`.
///
/// In light the pill is the label's color, solid, with black or white text,
/// whichever reads on it, and a border a quarter darker that shows only on
/// a label nearly as light as the page. In dark the pill is the color at
/// 18% with the color as its text and its border at 30%, lifted toward
/// light for a dark label so its name reads on the dark page.
pub fn colors(color: Rgba, dark: bool) -> Colors {
    let lightness = perceived_lightness(color);
    let hsla = Hsla::from(color);
    if dark {
        // GitHub's `--lighten-by`: how far under the threshold the label is,
        // in points of lightness, and nothing for a label over it.
        let lift = (DARK_THRESHOLD - lightness).max(0.);
        let ink = Hsla {
            l: (hsla.l + lift).clamp(0., 1.),
            ..hsla
        };
        Colors {
            background: Hsla::from(color).opacity(DARK_BACKGROUND_ALPHA),
            foreground: ink,
            border: ink.opacity(DARK_BORDER_ALPHA),
        }
    } else {
        // GitHub's `--border-alpha`: none up to the threshold, then whole a
        // hundredth past it.
        let border_alpha = ((lightness - BORDER_THRESHOLD) * 100.).clamp(0., 1.);
        Colors {
            background: hsla,
            foreground: theme::label_ink(lightness < LIGHT_THRESHOLD),
            border: Hsla {
                l: (hsla.l - 0.25).clamp(0., 1.),
                a: border_alpha,
                ..hsla
            },
        }
    }
}

/// A label named `name` in GitHub's `color`, which may be missing or not a
/// color: such a label takes the theme's `secondary` pill instead.
pub fn github_label(name: impl Into<SharedString>, color: Option<&str>, cx: &App) -> Div {
    let theme = cx.theme();
    let colors = color
        .and_then(parse_hex)
        .map(|color| colors(color, theme.is_dark()))
        .unwrap_or(Colors {
            background: theme.secondary,
            foreground: theme.secondary_foreground,
            border: theme.border,
        });
    div()
        .flex()
        .items_center()
        .flex_none()
        .min_w_0()
        .max_w(px(MAX_WIDTH))
        .h(px(HEIGHT))
        .px(px(PADDING))
        .rounded_full()
        .border_1()
        .border_color(colors.border)
        .bg(colors.background)
        .child(
            div()
                .min_w_0()
                // The ink sits low in GPUI's centered line box at this size.
                .relative()
                .top(px(-1.))
                .text_size(px(10.))
                .line_height(px(HEIGHT - 2.))
                .font_bold()
                .text_color(colors.foreground)
                .truncate()
                .child(name.into()),
        )
}
