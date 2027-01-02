//! A provider's usage: its mark, a window's meter and share used, and a
//! window's row in its details.

use std::sync::{Arc, OnceLock};

use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_core::usage_pace;
use tern_protocol::usage_limits::UsageWindow;
use tern_providers::provider_settings::Service;
use tern_providers::usage_limits::{self, Status};
use tern_ui::live_tooltip::LiveTooltip as _;

use crate::text::t;

const ANTIGRAVITY_PNG: &[u8] = include_bytes!("../assets/providers/antigravity.png");

fn antigravity_image() -> Arc<Image> {
    static IMAGE: OnceLock<Arc<Image>> = OnceLock::new();
    IMAGE
        .get_or_init(|| {
            Arc::new(Image::from_bytes(
                ImageFormat::Png,
                ANTIGRAVITY_PNG.to_vec(),
            ))
        })
        .clone()
}

/// Codex's mark as an [`Icon`], for buttons whose `.icon(...)` slot takes an
/// icon directly.
pub(crate) fn codex_icon(size: f32, cx: &App) -> Icon {
    Icon::default()
        .data(include_bytes!("../assets/providers/openai.svg"))
        .size(px(size))
        .text_color(cx.theme().foreground)
}

/// A provider's mark: the logo upstream's web app shows for it, else a
/// neutral glyph.
pub fn provider_icon(driver: Option<&str>, size: f32, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let (svg, color): (&[u8], Hsla) = match driver.and_then(Service::of_driver) {
        Some(Service::Codex) => return codex_icon(size, cx).into_any_element(),
        Some(Service::Claude) => (
            include_bytes!("../assets/providers/claude.svg"),
            tern_ui::theme::claude_mark(),
        ),
        Some(Service::Google) => {
            return img(antigravity_image())
                .size(px(size))
                .flex_none()
                .object_fit(ObjectFit::Contain)
                .into_any_element();
        }
        None => {
            return Icon::new(IconName::Bot)
                .size(px(size))
                .text_color(theme.muted_foreground)
                .into_any_element();
        }
    };
    Icon::default()
        .data(svg)
        .size(px(size))
        .text_color(color)
        .into_any_element()
}

fn status_color(status: Status, cx: &App) -> Hsla {
    let theme = cx.theme();
    match status {
        Status::Ok => theme.success,
        Status::Warning => theme.warning,
        Status::Urgent => theme.danger,
    }
}

/// How wide a window's bar is beside its name, when it resets and the share
/// used: wide enough that its fill and its pace marker read at a glance,
/// while the thread panel's rows stay on one line.
pub const METER_WIDTH: f32 = 64.;

/// How full a window is, as a bar in its `status` color, with a thin marker
/// where even use would be by now (a share from 0 to 100), drawn as the
/// context meter marks where the provider compacts.
pub fn meter(used_percent: f64, status: Status, pace: Option<f64>, width: Pixels, cx: &App) -> Div {
    let theme = cx.theme();
    let share = (usage_limits::percent(used_percent) / 100.) as f32;
    div()
        .relative()
        .w(width)
        .h(px(5.))
        .flex_shrink_0()
        .rounded_full()
        .overflow_hidden()
        .bg(theme.muted_foreground.opacity(0.2))
        .child(
            div()
                .h_full()
                .w(relative(share))
                .bg(status_color(status, cx)),
        )
        .when_some(pace, |bar, pace| {
            bar.child(
                div()
                    .absolute()
                    .top_0()
                    .h_full()
                    .w(px(2.))
                    .left(relative((pace.clamp(0., 100.) / 100.) as f32))
                    .bg(theme.muted_foreground),
            )
        })
}

/// The share used, in a fixed width so items line up, in its bar's `status`
/// color once it warns.
pub fn percent_text(used_percent: f64, status: Status, cx: &App) -> Div {
    let color = match status {
        Status::Ok => cx.theme().foreground,
        _ => status_color(status, cx),
    };
    div()
        .w(px(44.))
        .flex_shrink_0()
        .whitespace_nowrap()
        .text_right()
        .text_size(px(12.))
        .font_medium()
        .font_features(FontFeatures(std::sync::Arc::new(vec![("tnum".into(), 1)])))
        .text_color(color)
        .child(format!("{}%", usage_limits::percent(used_percent)))
}

/// How a window's row marks its even pace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaceMark {
    /// No marker, for a row whose reset time is not its window's, such as
    /// a pool's next refill.
    Hidden,
    /// The marker alone, where a card the row opens on hover explains it.
    Marker,
    /// The marker, and hover text over the row that says what it means.
    Explained,
}

/// A window in the details: its name, when it resets, its bar and the
/// share used. The name truncates first, so the row stays on one line. The
/// bar and the share take their color from the share used and, where the row
/// marks the pace, from the use projected at the reset, which the hover text
/// then gives as the reason.
pub fn window_row(
    window: &UsageWindow,
    label: String,
    mark: PaceMark,
    locale: tern_l10n::Locale,
    cx: &App,
) -> AnyElement {
    let muted = cx.theme().muted_foreground;
    let pace = (mark != PaceMark::Hidden)
        .then(|| usage_pace::pace_now(window))
        .flatten();
    let status = usage_limits::status(window.used_percent, pace.as_ref());
    let row = h_flex()
        .gap_2()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(11.))
                .text_color(muted)
                .child(label),
        )
        .children(
            window
                .resets_at
                .as_deref()
                .and_then(|at| usage_limits::until_now(at, locale))
                .map(|resets| {
                    div()
                        .flex_shrink_0()
                        .whitespace_nowrap()
                        .text_size(px(11.))
                        .text_color(muted)
                        .child(resets)
                }),
        )
        .child(meter(
            window.used_percent,
            status,
            pace.map(|pace| pace.percent),
            px(METER_WIDTH),
            cx,
        ))
        .child(percent_text(window.used_percent, status, cx));
    match pace.filter(|_| mark == PaceMark::Explained) {
        Some(pace) => {
            let words = &t(cx).limits;
            let mut text = (words.pace)(pace.rounded(), pace.standing());
            if usage_limits::runs_out_early(window.used_percent, Some(&pace)) {
                text = format!("{text} {}", words.runs_out_early);
            }
            row.id(ElementId::Name(
                format!("usage-window-{}", window.id).into(),
            ))
            .live_tooltip(text)
            .into_any_element()
        }
        None => row.into_any_element(),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use gpui_kit::ImageFormat;

    use super::antigravity_image;

    #[test]
    fn antigravity_image_is_cached_png() {
        let first = antigravity_image();
        let second = antigravity_image();
        assert!(Arc::ptr_eq(&first, &second));
        assert_eq!(first.format, ImageFormat::Png);
        assert!(first.bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
        let width = u32::from_be_bytes(first.bytes[16..20].try_into().unwrap());
        let height = u32::from_be_bytes(first.bytes[20..24].try_into().unwrap());
        assert_eq!((width, height), (128, 128));
    }
}
