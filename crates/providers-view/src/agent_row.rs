//! An agent's row under the Agents heading of the Skills and Hooks sections:
//! its name and what it has, whether it gets what tern writes, and the
//! lines of what it has under them.

use gpui_kit::component::*;
use gpui_kit::*;
use tern_protocol::server::ServerProvider;

/// What a row says of whether its agent gets what tern writes.
pub(crate) struct Status {
    pub(crate) turned_off: &'static str,
    pub(crate) reaches: &'static str,
    pub(crate) does_not_reach: &'static str,
}

/// `provider`'s row: its name and `count` on one line, with its status at
/// the line's end, so the status lines up with the name whether or not
/// `details` follow under it.
pub(crate) fn agent_row(
    provider: &ServerProvider,
    receives: bool,
    status: Status,
    count: String,
    details: impl IntoIterator<Item = AnyElement>,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let name = provider
        .display_name
        .clone()
        .unwrap_or_else(|| provider.instance_id.clone());
    let (status, color) = if !provider.enabled {
        (status.turned_off, theme.muted_foreground)
    } else if receives {
        (status.reaches, theme.success)
    } else {
        (status.does_not_reach, theme.muted_foreground)
    };
    v_flex()
        .w_full()
        .min_h(px(56.))
        .justify_center()
        .gap_0p5()
        .py_2p5()
        .border_b_1()
        .border_color(theme.border)
        .child(
            h_flex()
                .w_full()
                .gap_2()
                .child(
                    div()
                        .min_w_0()
                        .text_sm()
                        .font_medium()
                        .truncate()
                        .child(name),
                )
                .child(
                    div()
                        .flex_none()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(count),
                )
                .child(div().flex_1())
                .child(div().flex_none().text_xs().text_color(color).child(status)),
        )
        .children(details)
        .into_any_element()
}
