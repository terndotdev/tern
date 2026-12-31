//! A subagent's tab in the panel beside its thread, and the tab that starts
//! a new one: a header over the subagent's conversation, which the app gives.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::*;
use gpui_kit::*;
use tern_protocol::ids::ThreadId;
use tern_ui::Sends;
use tern_ui::look::Lucide;

use crate::agents::{self, ProviderMark, StopSubagent, Summary};
use crate::text::t;

/// The user opens this subagent in the main view, in the thread's place.
pub struct ShowInMainView(pub ThreadId);

/// The user closes the tab of this subagent, or the one that starts a new one when
/// there is none.
pub struct CloseSubagent(pub Option<ThreadId>);

/// What a subagent's tab asks.
pub struct Asks {
    stop: Sends<StopSubagent>,
    show: Sends<ShowInMainView>,
    close: Sends<CloseSubagent>,
}

impl Asks {
    pub fn new(
        stop: Sends<StopSubagent>,
        show: Sends<ShowInMainView>,
        close: Sends<CloseSubagent>,
    ) -> Self {
        Self { stop, show, close }
    }
}

/// What the tab of a subagent shows.
pub struct SubagentTab {
    pub child: ThreadId,
    pub summary: Summary,
    pub mark: ProviderMark,
    pub conversation: AnyElement,
    pub asks: Asks,
}

/// What the tab that starts a new subagent shows.
pub struct NewSubagentTab {
    pub title: &'static str,
    /// The provider of the model it starts on.
    pub driver: Option<String>,
    /// The title of the thread it starts from.
    pub parent: Option<SharedString>,
    pub mark: ProviderMark,
    /// The one whose first message starts it.
    pub conversation: AnyElement,
    pub close: Sends<CloseSubagent>,
}

/// The tab of a subagent: a header with its title, its status and what can be
/// done with it, over its conversation.
pub fn tab(shown: SubagentTab, cx: &App) -> AnyElement {
    let SubagentTab {
        child,
        summary,
        mark,
        conversation,
        asks: Asks { stop, show, close },
    } = shown;
    let Summary {
        title,
        status,
        failed,
        driver,
        stop: stops,
    } = summary;
    let t = t(cx);
    let theme = cx.theme();
    let status = status.map(|status| {
        div()
            .flex_none()
            .text_xs()
            .text_color(if failed {
                theme.danger
            } else {
                theme.muted_foreground
            })
            .child(status)
    });
    let stop = stops.map(|command| {
        agents::stop_button("stop-subagent-tab", cx)
            .on_click(move |_, _, cx| stop.send(StopSubagent(command.clone()), cx))
    });
    let main_view = {
        let child = child.clone();
        Button::new("open-subagent-in-main-view")
            .ghost()
            .xsmall()
            .icon(Icon::new(Lucide::SquareArrowOutUpRight).size_3p5())
            .tooltip(t.open_subagent_in_main_view)
            .on_click(move |_, _, cx| show.send(ShowInMainView(child.clone()), cx))
    };
    let close = close_button("close-subagent-tab", Some(child), close, cx);
    let header = header(driver.as_deref(), mark, cx)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_xs()
                .font_medium()
                .child(title),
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

/// The tab that starts a new subagent: a header that says so and which thread it
/// starts from, over the conversation whose first message starts it.
pub fn new_tab(shown: NewSubagentTab, cx: &App) -> AnyElement {
    let NewSubagentTab {
        title,
        driver,
        parent,
        mark,
        conversation,
        close,
    } = shown;
    let close = close_button("close-new-subagent-tab", None, close, cx);
    let header = header(driver.as_deref(), mark, cx)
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
fn header(driver: Option<&str>, mark: ProviderMark, cx: &App) -> Div {
    h_flex()
        .h(px(36.))
        .flex_none()
        .items_center()
        .gap_1p5()
        .pl_3()
        .pr_1()
        .border_b_1()
        .border_color(cx.theme().border)
        .child(div().flex_none().child(mark(driver, 14., cx)))
}

/// The button that closes the tab of `child`, or the one that starts a new subagent.
fn close_button(
    id: &'static str,
    child: Option<ThreadId>,
    close: Sends<CloseSubagent>,
    cx: &App,
) -> Button {
    Button::new(id)
        .ghost()
        .xsmall()
        .icon(Icon::new(IconName::Close).size_3p5())
        .tooltip(t(cx).close_subagent)
        .on_click(move |_, _, cx| close.send(CloseSubagent(child.clone()), cx))
}

fn over(header: Div, conversation: AnyElement) -> AnyElement {
    v_flex()
        .size_full()
        .child(header)
        .child(div().flex_1().min_h_0().child(conversation))
        .into_any_element()
}
