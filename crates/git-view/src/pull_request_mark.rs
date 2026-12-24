//! The mark of a thread's pull request beside its title in the window's top
//! bar: its state's icon and its number.

use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_git::pull_request::DisplayState;
use tern_protocol::pull_request::ThreadPullRequestLink;
use tern_ui::live_tooltip::LiveTooltip as _;

use crate::pull_request_panel::{state_icon, tone_color};
use crate::text::t;

/// The mark of the pull request `link` names. A click on it does `open`.
pub fn mark<H: 'static>(
    link: &ThreadPullRequestLink,
    open: fn(&mut H, &mut Window, &mut Context<H>),
    cx: &mut Context<H>,
) -> AnyElement {
    let state = link
        .snapshot
        .as_ref()
        .map_or(DisplayState::Open, |snapshot| {
            DisplayState::of(snapshot.state, snapshot.is_draft)
        });
    let color = tone_color(state.tone(), cx);
    let hover = cx.theme().accent;
    let tooltip = SharedString::from((t(cx).show_pull_request_tooltip)(link.number));
    h_flex()
        .id("pull-request-mark")
        .when(cfg!(windows), |mark| mark.occlude())
        .flex_none()
        .gap_1()
        .px_1p5()
        .py_0p5()
        .rounded_md()
        .text_xs()
        .text_color(color)
        .cursor_pointer()
        .hover(move |style| style.bg(hover))
        .child(Icon::empty().path(state_icon(state)).size_3())
        .child(format!("#{}", link.number))
        .live_tooltip(tooltip)
        .on_click(cx.listener(move |host, _, window, cx| open(host, window, cx)))
        .into_any_element()
}
