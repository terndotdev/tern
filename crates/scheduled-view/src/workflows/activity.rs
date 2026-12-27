//! The open run's activity: what failed, what was started
//! again and how far each step got, the latest first, after upstream's
//! `WorkflowRunFeed`.

use std::borrow::Cow;

use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_core::timestamps;
use tern_protocol::workflow::WorkflowRunDetail;
use tern_scheduled::workflows::activity::{Event, What, events};
use tern_scheduled::workflows::names::Names;
use tern_scheduled::workflows::steps::StepState;
use tern_ui::look::Lucide;

use super::run::section;
use super::text::t;
use super::{marks, names};

pub(super) fn render(detail: &WorkflowRunDetail, cx: &App) -> AnyElement {
    let text = t(cx);
    let names = names(&detail.run.workflow, cx);
    section(text.activity, cx)
        .pt_5()
        .child(
            v_flex()
                .id("workflow-activity")
                .role(Role::List)
                .aria_label(text.activity)
                .w_full()
                .pt_1()
                .gap_2()
                .children(
                    events(detail)
                        .iter()
                        .map(|event| render_event(event, names, cx)),
                ),
        )
        .into_any_element()
}

fn render_event(event: &Event, names: Names, cx: &App) -> AnyElement {
    let text = t(cx);
    let theme = cx.theme();
    let what = text.happened(&event.what, names);
    let decided = match event.what {
        What::Decided(decision) => [
            decision.reason.as_deref().map(Cow::Borrowed),
            text.decided_by(decision).map(Cow::Owned),
        ],
        _ => [None, None],
    };
    let why = event.why.map(|why| names.detail(why));
    let when = timestamps::day_aware_now(event.at, tern_ui::text::locale(cx));
    let what = div().min_w_0().child(what);
    h_flex()
        .w_full()
        .items_start()
        .gap_2()
        .text_sm()
        .line_height(rems(1.25))
        .child(h_flex().flex_none().h_5().child(icon(&event.what, cx)))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_0p5()
                .child(match event.step {
                    Some(step) => h_flex()
                        .flex_wrap()
                        .gap_x_2()
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .child(names.step(step).into_owned()),
                        )
                        .child(what.text_color(theme.muted_foreground)),
                    None => what,
                })
                .children(decided.into_iter().chain([why]).flatten().map(|why| {
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(why.into_owned())
                })),
        )
        .when_some(when, |row, when| {
            row.child(
                h_flex()
                    .flex_none()
                    .h_5()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(when),
            )
        })
        .into_any_element()
}

/// What comes of a step looks as the step itself does. What started is marked
/// apart from it, with nothing that turns.
fn icon(what: &What, cx: &App) -> AnyElement {
    let quiet = |icon: Lucide| {
        Icon::new(icon)
            .size_3p5()
            .flex_none()
            .text_color(cx.theme().muted_foreground)
            .into_any_element()
    };
    match what {
        What::RunStarted | What::Started { attempt: 0 | 1 } => quiet(Lucide::Play),
        What::Started { .. } => quiet(Lucide::RotateCw),
        What::RunEnded(state) => marks::run_icon(*state, cx),
        What::Queued { .. } => marks::step_icon(StepState::Queued, cx),
        What::Asked => marks::step_icon(StepState::NeedsYou, cx),
        What::Decided(_) | What::Completed => marks::step_icon(StepState::Completed, cx),
        What::Failed => marks::step_icon(StepState::Failed, cx),
        What::Interrupted => marks::step_icon(StepState::Interrupted, cx),
    }
}
