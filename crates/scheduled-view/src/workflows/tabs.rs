//! A row of tabs, as upstream's over its list of runs.

use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// Tabs for `options`, each with its label and the selector of tests, with
/// `current` chosen. With `stretch` they share the width there is.
pub(super) fn tabs<T: Copy + PartialEq + 'static>(
    id: &'static str,
    name: &'static str,
    options: impl IntoIterator<Item = (T, &'static str, String)>,
    current: T,
    stretch: bool,
    choose: impl Fn(T, &mut Window, &mut App) + Clone + 'static,
    cx: &App,
) -> Stateful<Div> {
    let theme = cx.theme();
    let (muted, foreground, accent, ring) = (
        theme.muted_foreground,
        theme.foreground,
        theme.accent,
        theme.ring,
    );
    let tabs = options.into_iter().map(move |(value, label, selector)| {
        let chosen = value == current;
        let choose = choose.clone();
        h_flex()
            .id(label)
            .debug_selector(move || selector)
            .role(Role::Tab)
            .aria_label(label)
            .aria_selected(chosen)
            .tab_index(0)
            .map(|tab| match stretch {
                true => tab.flex_1(),
                false => tab.flex_none().px_2p5(),
            })
            .h_6()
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
            .on_click(move |_, window, cx| choose(value, window, cx))
            .child(label)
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
