//! A subagent's tab in the panel beside its thread, and the tab that starts
//! a new one: a header over the subagent's conversation, which the app gives.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::*;
use gpui_kit::*;
use tern_protocol::command::Command;
use tern_protocol::ids::ThreadId;
use tern_ui::look::Lucide;

use crate::agents::{self, Summary};
use crate::text::t;

/// What the tabs ask of the app.
pub trait Host: Sized + 'static {
    /// The logo of the provider `driver` names, or a neutral mark, `size`
    /// pixels wide.
    fn provider_mark(driver: Option<&str>, size: f32, cx: &App) -> AnyElement;

    /// Sends `command`, which stops a subagent.
    fn stop_subagent(&mut self, command: Command, cx: &mut Context<Self>);

    /// Opens the subagent `child` in the main view, in the thread's place.
    fn show_in_main_view(&mut self, child: ThreadId, window: &mut Window, cx: &mut Context<Self>);

    /// Closes the tab of the subagent `child`, or the one that starts a new
    /// subagent when `None`.
    fn close_subagent(&mut self, child: Option<&ThreadId>, cx: &mut Context<Self>);
}

/// The tab of the subagent `child`: a header with its title, its status and
/// what can be done with it, over its `conversation`.
pub fn tab<H: Host>(
    child: &ThreadId,
    summary: Summary,
    conversation: impl IntoElement,
    cx: &Context<H>,
) -> AnyElement {
    let t = t(cx);
    let theme = cx.theme();
    let status = summary.status.map(|status| {
        div()
            .flex_none()
            .text_xs()
            .text_color(if summary.failed {
                theme.danger
            } else {
                theme.muted_foreground
            })
            .child(status)
    });
    let stop = summary.stop.map(|command| {
        agents::stop_button("stop-subagent-tab", cx)
            .on_click(cx.listener(move |this, _, _, cx| this.stop_subagent(command.clone(), cx)))
    });
    let main_view = {
        let child = child.clone();
        Button::new("open-subagent-in-main-view")
            .ghost()
            .xsmall()
            .icon(Icon::new(Lucide::SquareArrowOutUpRight).size_3p5())
            .tooltip(t.open_subagent_in_main_view)
            .on_click(cx.listener(move |this, _, window, cx| {
                this.show_in_main_view(child.clone(), window, cx);
            }))
    };
    let close = {
        let child = child.clone();
        close_button("close-subagent-tab", cx)
            .on_click(cx.listener(move |this, _, _, cx| this.close_subagent(Some(&child), cx)))
    };
    let header = header::<H>(summary.driver.as_deref(), cx)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_xs()
                .font_medium()
                .child(summary.title),
        )
        .children(status)
        .child(
            h_flex()
                .flex_none()
                .children(stop)
                .child(main_view)
                .child(close),
        );
    over(header, conversation)
}

/// The tab that starts a new subagent: a header that says `title` and the
/// thread it starts from, `parent`, over the `conversation` whose first
/// message starts it. `driver` is the provider of the model it starts on.
pub fn new_tab<H: Host>(
    title: &'static str,
    driver: Option<&str>,
    parent: Option<SharedString>,
    conversation: impl IntoElement,
    cx: &Context<H>,
) -> AnyElement {
    let close = close_button("close-new-subagent-tab", cx)
        .on_click(cx.listener(|this, _, _, cx| this.close_subagent(None, cx)));
    let header = header::<H>(driver, cx)
        .child(div().flex_none().text_xs().font_medium().child(title))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .children(parent),
        )
        .child(close);
    over(header, conversation)
}

/// A tab's header, led by the logo of the provider `driver` names.
fn header<H: Host>(driver: Option<&str>, cx: &App) -> Div {
    h_flex()
        .h(px(36.))
        .flex_none()
        .items_center()
        .gap_1p5()
        .pl_3()
        .pr_1()
        .border_b_1()
        .border_color(cx.theme().border)
        .child(div().flex_none().child(H::provider_mark(driver, 14., cx)))
}

fn close_button(id: &'static str, cx: &App) -> Button {
    Button::new(id)
        .ghost()
        .xsmall()
        .icon(Icon::new(IconName::Close).size_3p5())
        .tooltip(t(cx).close_subagent)
}

fn over(header: Div, conversation: impl IntoElement) -> AnyElement {
    v_flex()
        .size_full()
        .child(header)
        .child(div().flex_1().min_h_0().child(conversation))
        .into_any_element()
}
