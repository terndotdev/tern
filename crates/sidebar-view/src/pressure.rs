//! Severe resource pressure in the sidebar footer and thread list.

use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::*;
use gpui_kit::*;
use tern_ui::look::Lucide;

pub fn warning(title: &'static str, cx: &App) -> Stateful<Div> {
    let theme = cx.theme();
    h_flex()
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
                        .child(crate::text::t(cx).pressure_help),
                ),
        )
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
        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
}
