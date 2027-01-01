//! The start screen while the lack of Node holds tern to it
//! (`tern_connections::node_lock`): what is missing and what to do about it,
//! over the form that pairs with a server on another computer, which opens
//! tern without Node here.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::*;
use gpui_kit::*;
use tern_connections::node::NoNode;

use crate::connect::render_connect;
use crate::front;
use crate::host::Host;
use crate::node_setting::unfit;
use crate::text::t;

/// The screen, in the window's main area. It scrolls where the window is too
/// low for it.
pub fn render_lock<H: Host>(
    this: &H,
    no_node: &NoNode,
    cx: &mut Context<H>,
) -> impl IntoElement + use<H> {
    let (theme, t) = (cx.theme(), t(cx));
    let (border, danger) = (theme.border, theme.danger);
    let muted = theme.muted_foreground;
    let looking = front::is_looking(cx);
    // The Node there is, and what is wrong with it.
    let problem = match no_node {
        NoNode::Unfit(path, error) => Some(unfit(path, error, t)),
        NoNode::NotFound => None,
    };
    let buttons = h_flex()
        .flex_wrap()
        .gap_2()
        .child(
            Button::new("node-download")
                .primary()
                .small()
                .label(t.lock_download)
                .on_click(|_, _, cx| cx.open_url(crate::text::t(cx).lock_download_url)),
        )
        .child(
            Button::new("node-settings")
                .debug_selector(|| "node-settings".into())
                .outline()
                .small()
                .label(t.lock_settings)
                .on_click(cx.listener(|this, _, window, cx| this.open_node_setting(window, cx))),
        )
        .child(
            Button::new("node-look-again")
                .ghost()
                .small()
                .label(if looking {
                    t.cli_checking
                } else {
                    t.lock_look_again
                })
                .disabled(looking)
                .on_click(cx.listener(|this, _, _, cx| front::look_again(this, cx))),
        );
    let missing = v_flex()
        .debug_selector(|| "node-lock".into())
        .w_full()
        .gap_3()
        .child(div().text_lg().child(t.lock_title))
        .child(
            v_flex()
                .gap_1()
                .text_sm()
                .child(div().text_color(muted).child(t.lock_help))
                .children(problem.map(|problem| div().text_color(danger).child(problem))),
        )
        .child(buttons);
    div()
        .id("node-lock")
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .h_full()
        .px_6()
        .overflow_y_scroll()
        .child(
            v_flex()
                .m_auto()
                .flex_none()
                .w_full()
                .max_w(px(420.))
                .py_6()
                .gap_6()
                .child(missing)
                .child(div().w_full().border_t_1().border_color(border))
                // tern still follows the server here, so the footer says what is not saved.
                .child(render_connect(this, None, cx)),
        )
}
