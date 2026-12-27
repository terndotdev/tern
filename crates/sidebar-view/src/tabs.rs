//! The tabs over the sidebar's list, on a server that runs workflows: its
//! threads, and its workflow runs. The Workflows tab says how many runs need
//! the user and how many are under way, whichever tab is on.

use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_ui::live_tooltip::LiveTooltip as _;
use tern_ui::look::Spinner;

use crate::text::{Text, t};

#[cfg(test)]
mod tests;

/// What the sidebar lists.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Tab {
    #[default]
    Threads,
    Workflows,
}

/// The most runs a tab counts. What a screen reader says and the tooltip have
/// the exact number, as the headings over the runs do.
const MOST: usize = 99;

/// `count` as a tab shows it, so that the label beside it always has room.
fn shown(count: usize) -> String {
    match count {
        0..=MOST => count.to_string(),
        _ => format!("{MOST}+"),
    }
}

/// How many workflow runs go on.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Live {
    pub needs_review: usize,
    pub running: usize,
}

impl Live {
    /// The color that stands for them all, that of what needs the user first.
    /// `None` while nothing goes on.
    pub(crate) fn color(self, cx: &App) -> Option<Hsla> {
        let theme = cx.theme();
        match self {
            Self {
                needs_review: 1.., ..
            } => Some(theme.warning),
            Self { running: 1.., .. } => Some(theme.info),
            _ => None,
        }
    }

    /// They all in words. `None` while nothing goes on.
    pub(crate) fn words(self, text: &Text) -> Option<String> {
        let needs_review =
            (self.needs_review > 0).then(|| (text.runs_need_review)(self.needs_review));
        let running = (self.running > 0).then(|| (text.runs_running)(self.running));
        let words: Vec<_> = needs_review.into_iter().chain(running).collect();
        (!words.is_empty()).then(|| words.join(", "))
    }
}

/// What a screen reader says of a tab, with the runs that go on in `words`.
fn spoken(label: &str, words: Option<&str>) -> String {
    match words {
        Some(words) => format!("{label}. {words}"),
        None => label.to_owned(),
    }
}

/// The tabs, with `current` on. A press on one calls `show`, unless they are
/// `locked`.
pub(crate) fn tabs(
    current: Tab,
    live: Live,
    locked: bool,
    show: impl Fn(Tab, &mut Window, &mut App) + Clone + 'static,
    cx: &App,
) -> Stateful<Div> {
    let text = t(cx);
    let tabs = [Tab::Threads, Tab::Workflows].map(|value| {
        let (selector, label) = match value {
            Tab::Threads => ("sidebar-tab-threads", text.threads),
            Tab::Workflows => ("sidebar-tab-workflows", text.workflows),
        };
        let (chosen, show) = (value == current, show.clone());
        let live = (value == Tab::Workflows).then_some(live);
        let words = live.and_then(|live| live.words(text));
        let theme = cx.theme();
        let (muted, foreground, ring) = (
            theme.muted_foreground,
            theme.sidebar_accent_foreground,
            theme.ring,
        );
        h_flex()
            .id(selector)
            .debug_selector(|| selector.into())
            .role(Role::Tab)
            .aria_label(spoken(label, words.as_deref()))
            .aria_selected(chosen)
            .when(!locked, |tab| {
                tab.tab_index(0)
                    .on_click(move |_, window, cx| show(value, window, cx))
            })
            // One with marks takes the room it needs from the other.
            .flex_auto()
            .min_w_0()
            .h_6()
            .px_1()
            .gap_1p5()
            .justify_center()
            .rounded_sm()
            .border_1()
            .border_color(transparent_black())
            .focus_visible(move |style| style.border_color(ring))
            .text_xs()
            .cursor_pointer()
            .map(|tab| match chosen {
                true => tab
                    .bg(theme.sidebar_accent)
                    .font_medium()
                    .text_color(foreground),
                false => tab
                    .text_color(muted)
                    .hover(move |style| style.text_color(foreground)),
            })
            .child(
                div()
                    .debug_selector(move || format!("{selector}-label"))
                    .min_w_0()
                    .truncate()
                    .child(label),
            )
            .children(live.map(|live| marks(live, cx)))
            .when_some(words, |tab, words| tab.live_tooltip(words))
    });
    let theme = cx.theme();
    h_flex()
        .id("sidebar-tabs")
        .role(Role::TabList)
        .aria_label(text.sidebar_tabs)
        .w_full()
        .p_0p5()
        .gap_0p5()
        .rounded(theme.radius)
        .border_1()
        .border_color(theme.sidebar_border)
        .children(tabs)
}

/// A dot and how many runs need the user, a spinner and how many are under
/// way, each while there are any.
fn marks(live: Live, cx: &App) -> Div {
    let theme = cx.theme();
    let mark = |selector: &'static str, mark: AnyElement, count: usize, color: Hsla| {
        h_flex()
            .debug_selector(move || selector.into())
            .gap_1()
            .font_medium()
            .text_color(color)
            .child(mark)
            .child(shown(count))
    };
    h_flex()
        .flex_none()
        .gap_1p5()
        .when(live.needs_review > 0, |marks| {
            let dot = div().size_1p5().rounded_full().bg(theme.warning);
            marks.child(mark(
                "sidebar-runs-need-review",
                dot.into_any_element(),
                live.needs_review,
                theme.warning,
            ))
        })
        .when(live.running > 0, |marks| {
            let spinner = Spinner::new().xsmall().color(theme.info);
            marks.child(mark(
                "sidebar-runs-running",
                spinner.into_any_element(),
                live.running,
                theme.info,
            ))
        })
}
