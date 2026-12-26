//! A row of tabs, as upstream's over its list of runs.

use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_ui::look::Lucide;

/// What a tab says.
pub(super) struct Label {
    pub(super) text: &'static str,
    /// How much under it waits for the user, which stands out while there is
    /// any.
    pub(super) waits: usize,
}

impl From<&'static str> for Label {
    fn from(text: &'static str) -> Self {
        Self { text, waits: 0 }
    }
}

/// Tabs for `options`, each with its label and the selector of tests, with
/// `current` chosen. With `stretch` they share the width there is.
pub(super) fn tabs<T: Copy + PartialEq + 'static>(
    id: &'static str,
    name: &'static str,
    options: impl IntoIterator<Item = (T, impl Into<Label>, String)>,
    current: T,
    stretch: bool,
    choose: impl Fn(T, &mut Window, &mut App) + Clone + 'static,
    cx: &App,
) -> Stateful<Div> {
    let theme = cx.theme();
    let (muted, foreground, accent, ring, warning) = (
        theme.muted_foreground,
        theme.foreground,
        theme.accent,
        theme.ring,
        theme.warning,
    );
    let tabs = options.into_iter().map(move |(value, label, selector)| {
        let Label { text: label, waits } = label.into();
        let chosen = value == current;
        let choose = choose.clone();
        // One alone is what the label says.
        let count = (waits > 1).then(|| waits.to_string());
        let said = match &count {
            Some(count) => format!("{label} {count}"),
            None => label.to_owned(),
        };
        h_flex()
            .id(label)
            .debug_selector(move || selector)
            .role(Role::Tab)
            .aria_label(said)
            .aria_selected(chosen)
            .tab_index(0)
            .map(|tab| match stretch {
                true => tab.flex_1(),
                false => tab.flex_none().px_2p5(),
            })
            .h_6()
            .gap_1()
            .justify_center()
            .rounded_sm()
            .border_1()
            .border_color(transparent_black())
            .focus_visible(move |style| style.border_color(ring))
            .text_xs()
            .cursor_pointer()
            .map(|tab| match chosen {
                true => tab.bg(accent).font_medium().text_color(foreground),
                false => tab
                    .text_color(muted)
                    .hover(move |style| style.text_color(foreground)),
            })
            .when(waits > 0, |tab| {
                let mark = Icon::new(Lucide::CircleAlert).size_3().flex_none();
                tab.font_medium().text_color(warning).child(mark)
            })
            .on_click(move |_, window, cx| choose(value, window, cx))
            .child(label)
            .children(count)
    });
    h_flex()
        .id(id)
        .role(Role::TabList)
        .aria_label(name)
        .p_0p5()
        .gap_0p5()
        .rounded(theme.radius)
        .border_1()
        .border_color(theme.border)
        .children(tabs)
}
