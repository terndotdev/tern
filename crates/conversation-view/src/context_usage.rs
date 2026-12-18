//! The thread panel's context section: how full the model's context
//! window is, what fills it, and when the provider compacts it or its
//! prompt cache runs out.

use gpui_kit::base::Progress;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_conversation::context::{self, ContextUsage, Part};

use crate::text;

/// The section's rows for `usage`, with the share of the window in use
/// that its heading carries.
pub fn section(usage: &ContextUsage, cx: &App) -> (AnyElement, String) {
    let t = text::t(cx);
    let theme = cx.theme();
    let used = context::format_tokens(usage.used);
    let window = context::format_tokens(usage.window);
    let percent = usage.percent() as f32;
    let rounded = usage.rounded_percent();
    let label = (t.context_label)(&used, &window, rounded);
    let color = if usage.is_critical() {
        theme.warning
    } else {
        theme.foreground
    };
    let bar = Progress::new("thread-context-bar")
        .value(percent)
        .accessibility_label(label.clone())
        .relative()
        .h(px(6.))
        .flex_1()
        .overflow_hidden()
        .rounded_full()
        .bg(color.opacity(0.2))
        .child(
            div()
                .absolute()
                .left_0()
                .top_0()
                .h_full()
                .w(relative(percent / 100.))
                .rounded_full()
                .bg(color),
        )
        .when_some(usage.auto_compact_at, |bar, at| {
            bar.child(
                div()
                    .absolute()
                    .top_0()
                    .h_full()
                    .w(px(2.))
                    .left(relative(usage.share(at) as f32 / 100.))
                    .bg(theme.muted_foreground),
            )
        });
    let row = |name: &'static str, value: String| {
        h_flex()
            .justify_between()
            .gap_2()
            .text_xs()
            .child(name)
            .child(div().text_color(theme.muted_foreground).child(value))
    };
    let note = |text: String| {
        div()
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(text)
    };
    let parts = usage.parts.iter().map(|(part, tokens)| {
        let name = match part {
            Part::Input => t.context_input,
            Part::CachedInput => t.context_cached_input,
            Part::Output => t.context_output,
            Part::Reasoning => t.context_reasoning,
        };
        row(name, format_share(usage.share(*tokens)))
    });
    let cache = usage
        .cache_minutes_left(jiff::Timestamp::now())
        .map(|minutes| match minutes {
            0 => t.context_cache_expired.to_owned(),
            minutes => (t.context_cache_expires)(minutes),
        });
    let notes: Vec<String> = [
        usage
            .auto_compact_at
            .map(|at| (t.context_auto_compacts)(usage.share(at).round() as u32)),
        cache,
        usage
            .compacted
            .then(|| t.context_after_compaction.to_owned()),
    ]
    .into_iter()
    .flatten()
    .collect();
    let body = v_flex()
        .px(px(10.))
        .pt_1()
        .pb_2()
        .gap_2()
        .child(
            h_flex()
                .id("thread-context-usage")
                .gap_3()
                .text_xs()
                .child(bar)
                .child(
                    div()
                        .flex_none()
                        .text_color(theme.muted_foreground)
                        .child(format!("{used} / {window}")),
                )
                .tooltip(move |window, cx| Tooltip::new(label.clone()).build(window, cx)),
        )
        .when(!usage.parts.is_empty(), |card| {
            card.child(v_flex().gap_1().children(parts))
        })
        .when(!notes.is_empty(), |card| {
            card.child(v_flex().gap_1().children(notes.into_iter().map(note)))
        })
        .into_any_element();
    (body, format!("{rounded}%"))
}

/// A share of the window: "22.5%", or "40%" when whole.
fn format_share(percent: f64) -> String {
    let shown = format!("{percent:.1}");
    format!("{}%", shown.strip_suffix(".0").unwrap_or(&shown))
}
