//! The marks find leaves in the conversation's text, as upstream's
//! `threadFindHighlights`: a fill behind every match on screen, another
//! behind the selected one, and the selected one scrolled into view.
//!
//! A Markdown row that holds matches is drawn from a text view state of its
//! own while find shows them, so the marks can be set on it; the rest keep
//! the state the text view keeps for itself.

use std::ops::Range;

use gpui_kit::base::text::{RangeHighlight, RenderedText, TextViewState};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::*;
use tern_ui::look;

use crate::code_block::CodeFind;

/// What the marks were last set from, so a frame that changes none of it
/// sets nothing, and the navigation last scrolled to.
#[derive(Default)]
struct Applied {
    key: Option<(RenderedText, SharedString, Option<usize>, bool)>,
    revealed: Option<u64>,
}

/// What find marks in one row.
#[derive(Default)]
pub struct RowMarks {
    /// The state its Markdown is drawn from, with the marks set on it.
    pub text: Option<Entity<TextViewState>>,
    /// For text drawn as it is, the ranges to mark and whether each is the
    /// selected match.
    pub plain: Vec<(Range<usize>, bool)>,
    /// What its code blocks mark.
    pub code: Option<CodeFind>,
}

/// What find marks in one text view.
pub struct Marks<'a> {
    pub query: &'a SharedString,
    /// Which of the ranges is the selected match.
    pub active: Option<usize>,
    /// The navigation that selected it, when the view should scroll to it:
    /// each navigation scrolls once.
    pub reveal: Option<u64>,
}

/// The state of the Markdown text view `key` names under the element being
/// drawn, showing `source`, with the ranges `ranges` reads from its rendered
/// text marked. `ranges` gives one entry per match, `None` for one that is
/// not drawn in this view, so `marks.active` indexes it.
pub fn marked_state(
    key: SharedString,
    source: &SharedString,
    marks: Marks<'_>,
    ranges: impl FnOnce(&RenderedText) -> Vec<Option<Range<usize>>>,
    window: &mut Window,
    cx: &mut App,
) -> Entity<TextViewState> {
    let state =
        window.use_keyed_state(key.clone(), cx, |_, cx| TextViewState::markdown(source, cx));
    state.update(cx, |state, cx| state.set_text(source, cx));
    let applied =
        window.use_keyed_state(SharedString::from(format!("{key}-applied")), cx, |_, _| {
            Applied::default()
        });
    let rendered = state.read(cx).rendered_text();
    let colors = look::find_match(cx);
    let dark = cx.theme().is_dark();
    let key = (rendered.clone(), marks.query.clone(), marks.active, dark);
    let fresh = applied.read(cx).key.as_ref() != Some(&key);
    let reveal = marks
        .reveal
        .filter(|navigation| applied.read(cx).revealed != Some(*navigation))
        .zip(marks.active);
    let ranges = (fresh || reveal.is_some()).then(|| ranges(&rendered));
    if fresh && let Some(ranges) = &ranges {
        let mut highlights: Vec<RangeHighlight> = ranges
            .iter()
            .enumerate()
            .filter(|(index, _)| Some(*index) != marks.active)
            .filter_map(|(_, range)| range.clone())
            .map(|range| RangeHighlight::new(range, colors.fill))
            .collect();
        // The selected match paints last, over any it touches.
        if let Some(Some(range)) = marks.active.and_then(|active| ranges.get(active)) {
            highlights.push(RangeHighlight::new(range.clone(), colors.active_fill));
        }
        state.update(cx, |state, cx| {
            // Every range comes from this rendered text, so none is refused.
            let _ = state.set_range_highlights(highlights, cx);
        });
        applied.update(cx, |applied, _| applied.key = Some(key));
    }
    if let Some((navigation, active)) = reveal
        && let Some(Some(range)) = ranges
            .as_ref()
            .and_then(|ranges| ranges.get(active))
            .cloned()
        && state
            .update(cx, |state, cx| state.reveal_range(range, cx))
            .is_ok()
    {
        applied.update(cx, |applied, _| applied.revealed = Some(navigation));
    }
    state
}
