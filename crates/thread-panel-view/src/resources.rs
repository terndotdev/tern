//! The thread panel's CPU and memory rows.

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_protocol::thread_resources::{Sample, Usage};
use tern_thread_panel::resources::{cpu, memory};
use tern_ui::look::Lucide;

use crate::{card, text::t};

pub fn section(sample: &Sample, cx: &App) -> Option<(AnyElement, String)> {
    if sample.dedicated.is_none() && sample.shared.is_empty() {
        return None;
    }
    let cpu_text = metric(sample, |usage| usage.cpu_percent.map(cpu), cx);
    let memory_text = metric(sample, |usage| Some(memory(usage.resident_bytes)), cx);
    let summary = sample
        .dedicated
        .map(summary)
        .into_iter()
        .chain(
            sample
                .shared
                .iter()
                .map(|shared| format!("{} ({})", summary(shared.usage), t(cx).shared)),
        )
        .collect::<Vec<_>>()
        .join(" · ");
    let tooltip = shared_tooltip(sample, cx);
    let body = div()
        .child(row(
            "thread-cpu",
            Lucide::Cpu,
            "CPU",
            cpu_text,
            tooltip.clone(),
            cx,
        ))
        .child(row(
            "thread-memory",
            Lucide::MemoryStick,
            t(cx).memory,
            memory_text,
            tooltip,
            cx,
        ))
        .into_any_element();
    Some((body, summary))
}

fn summary(usage: Usage) -> String {
    let memory = memory(usage.resident_bytes);
    match usage.cpu_percent {
        Some(percent) => format!("{memory}, {}", cpu(percent)),
        None => memory,
    }
}

fn metric(sample: &Sample, format: impl Fn(Usage) -> Option<String>, cx: &App) -> String {
    sample
        .dedicated
        .and_then(&format)
        .into_iter()
        .chain(sample.shared.iter().filter_map(|shared| {
            let value = format(shared.usage)?;
            Some(format!("{value} ({})", t(cx).shared))
        }))
        .collect::<Vec<_>>()
        .join(" + ")
}

pub fn shared_tooltip(sample: &Sample, cx: &App) -> Option<String> {
    (!sample.shared.is_empty()).then(|| {
        sample
            .shared
            .iter()
            .map(|shared| (t(cx).shared_threads)(shared.thread_count))
            .collect::<Vec<_>>()
            .join("\n")
    })
}

fn row(
    id: &'static str,
    icon: Lucide,
    label: &str,
    value: String,
    tooltip: Option<String>,
    cx: &App,
) -> impl IntoElement {
    card::row(icon.into(), label.to_owned(), cx)
        .id(id)
        .child(card::end_text(value.into(), cx.theme().muted_foreground))
        .when_some(tooltip, |row, tooltip| {
            row.tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
        })
}
