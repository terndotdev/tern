//! Severe resource pressure in the sidebar footer and thread list.

use gpui_kit::component::*;
use gpui_kit::*;
use tern_protocol::performance::{Level, Pressure};
use tern_ui::live_tooltip::LiveTooltip as _;
use tern_ui::look::Lucide;

use crate::text::t;

/// The card that says the server runs short of memory, of CPU or of both,
/// while it does.
pub fn warning(pressure: &Pressure, cx: &App) -> Option<Stateful<Div>> {
    let t = t(cx);
    let title = match (
        pressure.memory == Level::Severe,
        pressure.cpu == Level::Severe,
    ) {
        (true, true) => t.pressure_both,
        (true, false) => t.pressure_memory,
        (false, true) => t.pressure_cpu,
        (false, false) => return None,
    };
    let theme = cx.theme();
    let card = h_flex()
        .id("host-pressure-warning")
        .m_2()
        .gap_2()
        .p_2()
        .rounded_md()
        .cursor_pointer()
        .bg(theme.warning.opacity(0.12))
        .text_color(theme.sidebar_foreground)
        .child(
            Icon::new(Lucide::CircleAlert)
                .size(px(16.))
                .flex_none()
                .text_color(theme.warning),
        )
        .child(
            v_flex()
                .min_w_0()
                .text_xs()
                .child(div().font_medium().child(title))
                .child(
                    div()
                        .text_color(theme.muted_foreground)
                        .child(t.pressure_help),
                ),
        );
    Some(card)
}

pub(crate) fn thread_mark(tip: SharedString, cx: &App) -> Stateful<Div> {
    div()
        .id("thread-pressure")
        .flex_none()
        .child(
            Icon::new(Lucide::CircleAlert)
                .size(px(13.))
                .text_color(cx.theme().warning),
        )
        .live_tooltip(tip)
}
