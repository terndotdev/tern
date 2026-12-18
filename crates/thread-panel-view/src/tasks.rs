//! The thread panel's task list section.

use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_protocol::thread::{PlanStep, PlanStepStatus};

use crate::text::t;

/// The agent's newest task list, each task marked done, under way or to
/// do, as the conversation's task row lists them, with how many are done.
/// An empty list shows no section.
pub fn section(steps: Vec<PlanStep>, cx: &App) -> Option<(AnyElement, String)> {
    if steps.is_empty() {
        return None;
    }
    let t = t(cx);
    let done = steps
        .iter()
        .filter(|step| step.status == PlanStepStatus::Completed)
        .count();
    let summary = (t.tasks_done)(done, steps.len());
    let theme = cx.theme();
    let (muted, text) = (theme.muted_foreground, theme.foreground.opacity(0.8));
    let rows = steps.into_iter().map(|step| {
        let completed = step.status == PlanStepStatus::Completed;
        let mark = match step.status {
            PlanStepStatus::Completed => "✓",
            PlanStepStatus::Running => "◐",
            PlanStepStatus::Pending | PlanStepStatus::Unknown => "○",
        };
        h_flex()
            .min_h(px(26.))
            .px(px(10.))
            .gap_2()
            .text_size(px(13.))
            .child(
                div()
                    .w_4()
                    .flex_none()
                    .text_center()
                    .text_color(muted)
                    .child(mark),
            )
            .child(
                div()
                    .min_w_0()
                    .text_color(if completed { muted } else { text })
                    .when(completed, |this| this.line_through())
                    .child(step.text),
            )
    });
    let body = v_flex()
        .children(rows.collect::<Vec<_>>())
        .into_any_element();
    Some((body, summary))
}
