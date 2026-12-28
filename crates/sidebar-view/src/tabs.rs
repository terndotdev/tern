//! The two buttons over the sidebar, in the window's top bar, that go between the
//! threads and the workflows on a server that runs these. That of the workflows
//! has a dot while runs go on, whichever of the two is on.

use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_ui::live_tooltip::LiveTooltip as _;
use tern_ui::look::{self, Lucide};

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

/// The buttons, with that of `current` on. A press on one calls `show`, unless
/// they are `locked`.
pub fn tabs(
    current: Tab,
    live: Live,
    locked: bool,
    show: impl Fn(Tab, &mut Window, &mut App) + Clone + 'static,
    cx: &App,
) -> Stateful<Div> {
    let text = t(cx);
    let theme = cx.theme();
    let tabs = [Tab::Threads, Tab::Workflows].map(|value| {
        let (selector, label, icon) = match value {
            Tab::Threads => ("sidebar-tab-threads", text.threads, Lucide::MessagesSquare),
            Tab::Workflows => ("sidebar-tab-workflows", text.workflows, Lucide::Workflow),
        };
        let (chosen, show) = (value == current, show.clone());
        let live = (value == Tab::Workflows).then_some(live);
        let words = live.and_then(|live| live.words(text));
        let said = spoken(label, words.as_deref());
        let (muted, foreground, ring) = (theme.muted_foreground, theme.foreground, theme.ring);
        let mark = live.and_then(|live| live.color(cx)).map(|color| {
            div()
                .debug_selector(|| "sidebar-runs-mark".into())
                .absolute()
                .top(px(1.))
                .right(px(2.))
                .size_1p5()
                .rounded_full()
                .bg(color)
        });
        let tab = h_flex()
            .id(selector)
            .debug_selector(|| selector.into())
            .role(Role::Tab)
            .aria_label(said.clone())
            .aria_selected(chosen)
            .when(!locked, |tab| {
                tab.tab_index(0)
                    .cursor_pointer()
                    .on_click(move |_, window, cx| show(value, window, cx))
            })
            .relative()
            .flex_none()
            .h_6()
            .w(px(28.))
            .justify_center()
            .when(!chosen, |tab| tab.text_color(muted));
        let hover = move |style: StyleRefinement| style.text_color(foreground);
        look::picked_with_hover(tab, chosen, hover, cx)
            .focus_visible(move |style| style.border_color(ring))
            .child(Icon::new(icon).size_3p5())
            .children(mark)
            .live_tooltip(said)
    });
    h_flex()
        .id("sidebar-tabs")
        .role(Role::TabList)
        .aria_label(text.sidebar_tabs)
        .flex_none()
        .p_0p5()
        .gap_0p5()
        .rounded(theme.radius)
        .bg(theme.tab_bar_segmented)
        .when(locked, |tabs| tabs.opacity(0.5))
        .children(tabs)
}
