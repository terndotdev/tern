//! The bar a panel finds text in with Cmd-F, as the conversation's find bar
//! looks: the query, which match is selected of how many, the buttons that
//! step through them, and the one that closes it. The Changes tab and the
//! terminal open it over what they show.

use gpui_kit::component::input::{Escape, Input, InputState};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _, h_flex};
use gpui_kit::*;
use tern_l10n::Locale;

use crate::look::{self, Lucide};

/// The bar's width, as the conversation's, upstream's
/// `--thread-details-panel-width`.
pub const WIDTH: Pixels = px(280.);

/// The bar's text in the language the window shows.
pub fn t(cx: &App) -> &'static Text {
    crate::text::pick(cx, &EN, &KO)
}

/// The bar's text in `locale`.
pub fn text(locale: Locale) -> &'static Text {
    tern_l10n::pick(locale, &EN, &KO)
}

pub struct Text {
    pub previous: &'static str,
    pub next: &'static str,
    pub close: &'static str,
}

const EN: Text = Text {
    previous: "Previous match",
    next: "Next match",
    close: "Close find",
};

const KO: Text = Text {
    previous: "이전 결과",
    next: "다음 결과",
    close: "찾기 닫기",
};

/// Which match is selected and how many there are, as the bar shows it:
/// nothing before a query is typed, "0/0" with no match, else "3/12".
pub fn count_label(query_empty: bool, selected: Option<usize>, total: usize) -> String {
    match (query_empty, selected) {
        (true, _) => String::new(),
        (false, Some(index)) if index < total => format!("{}/{total}", index + 1),
        (false, _) => format!("0/{total}"),
    }
}

/// The bar over `input`. `step` runs with -1 for the previous match and 1
/// for the next, and `close` with the close button or Esc.
pub fn find_bar(
    id: impl Into<ElementId>,
    input: &Entity<InputState>,
    selected: Option<usize>,
    total: usize,
    step: impl Fn(isize, &mut Window, &mut App) + 'static,
    close: impl Fn(&mut Window, &mut App) + 'static,
    cx: &App,
) -> Stateful<Div> {
    let theme = cx.theme();
    let t = t(cx);
    let query_empty = input.read(cx).value().is_empty();
    let label = count_label(query_empty, selected, total);
    let none = !query_empty && total == 0;
    let step = std::rc::Rc::new(step);
    let close = std::rc::Rc::new(close);
    let step_button = |id: &'static str, icon: Lucide, tooltip: &'static str, delta: isize| {
        let step = step.clone();
        look::icon_button(id, icon, tooltip)
            .disabled(total == 0)
            .on_click(move |_, window, cx| step(delta, window, cx))
    };
    let close_on_escape = close.clone();
    div()
        .id(id)
        .key_context("FindBar")
        .w(WIDTH)
        .capture_action(move |_: &Escape, window, cx| {
            cx.stop_propagation();
            close_on_escape(window, cx);
        })
        // A press on the bar stays on it, so the panel under it keeps its
        // place.
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            h_flex()
                .h(px(36.))
                .pl_3()
                .pr_1()
                .gap_1()
                .rounded(theme.radius_lg)
                .border_1()
                .border_color(theme.border)
                .bg(theme.popover)
                .shadow_lg()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_sm()
                        .child(Input::new(input).appearance(false).small()),
                )
                .child(
                    div()
                        .min_w(px(40.))
                        .text_center()
                        .text_xs()
                        .text_color(if none {
                            theme.danger
                        } else {
                            theme.muted_foreground
                        })
                        .child(label),
                )
                .child(step_button(
                    "find-previous",
                    Lucide::ChevronUp,
                    t.previous,
                    -1,
                ))
                .child(step_button("find-next", Lucide::ChevronDown, t.next, 1))
                .child(
                    look::icon_button("find-close", Lucide::X, t.close)
                        .on_click(move |_, window, cx| close(window, cx)),
                ),
        )
}

/// The match `delta` away from `selected` among `total`, going round at
/// either end, or the first or last when none is selected yet.
pub fn step(selected: Option<usize>, total: usize, delta: isize) -> Option<usize> {
    if total == 0 {
        return None;
    }
    Some(match selected {
        None if delta < 0 => total - 1,
        None => 0,
        Some(index) => (index as isize + delta).rem_euclid(total as isize) as usize,
    })
}

#[cfg(test)]
mod tests {
    use super::{count_label, step};

    #[test]
    fn the_count_shows_once_a_query_is_typed() {
        assert_eq!(count_label(true, None, 0), "");
        assert_eq!(count_label(false, None, 0), "0/0");
        assert_eq!(count_label(false, Some(2), 12), "3/12");
    }

    #[test]
    fn steps_go_round_at_either_end() {
        assert_eq!(step(None, 0, 1), None);
        assert_eq!(step(None, 3, 1), Some(0));
        assert_eq!(step(None, 3, -1), Some(2));
        assert_eq!(step(Some(2), 3, 1), Some(0));
        assert_eq!(step(Some(0), 3, -1), Some(2));
    }
}
