//! Text that stays on one line, such as a value beside its name or a title over
//! a page: it is cut with "…" where there is no room for it, and only then a
//! tooltip has all of it.

use gpui_kit::*;

use crate::live_tooltip::LiveTooltip as _;

/// What a cut line ends with.
const CUT: char = '…';

/// `text` on one line, whatever line breaks it has.
pub fn one_line(id: impl Into<ElementId>, text: impl Into<SharedString>) -> Stateful<Div> {
    let whole = text.into();
    let line = whole.replace(char::is_control, " ");
    one_line_of(id, StyledText::new(line), whole)
}

/// [`one_line`] for a `line` that has styles of its own, or says less than the
/// `whole` in its tooltip.
pub fn one_line_of(
    id: impl Into<ElementId>,
    line: StyledText,
    whole: impl Into<SharedString>,
) -> Stateful<Div> {
    let whole = whole.into();
    // Holds what was drawn of the line once it is on screen.
    let drawn = line.layout().clone();
    let is_cut = move || drawn.text().ends_with(CUT);
    div()
        .id(id)
        .min_w_0()
        .truncate()
        .child(line)
        .live_tooltip_if(is_cut, move |_, _| {
            let selector = whole.to_string();
            div().debug_selector(|| selector).child(whole.clone())
        })
}

#[cfg(test)]
mod tests;
