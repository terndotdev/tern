//! Where a layout puts the reader: as far from where they were as the wheel
//! turned, over the heights the rows have now.
//!
//! The list measures a row up to `LIST_OVERDRAW` before it comes into view and
//! counts with that height until it draws the row, and it guesses the height of
//! a row it never measured. Neither has to be the height the row is drawn with.
//! A long answer is parsed beside the window and gets another height once that
//! is done, which nobody tells the list. Going up into such a row by the
//! list's own numbers moved the conversation less or more than the wheel
//! turned (#1736). So the rows that come in at the top are measured here first.

use std::collections::HashMap;
use std::ops::Range;

use gpui_kit::*;

use super::ScrollerState;

/// The scrolls since the last layout, from `from` by `distance`. The list put
/// them at `to`.
#[derive(Clone, Copy)]
pub(super) struct Travel {
    pub(super) from: ListOffset,
    pub(super) distance: Pixels,
    pub(super) to: ListOffset,
}

/// What of the row at the top stays in place though the row changes.
#[derive(Clone, Copy)]
pub(super) struct Anchor {
    top: ListOffset,
    keeps: Keeps,
}

#[derive(Clone, Copy)]
enum Keeps {
    /// The text of the row that was the first and loses the room above it, as
    /// older rows come in there.
    Text,
    /// The end of a row the reader went up into, `visible` of which shows. Its
    /// height can change once more, which nobody tells the list, when its
    /// Markdown is parsed. A row the list had not measured yet, `new` to it,
    /// can also turn out to be another height once it says so, as a page does.
    End { visible: Pixels, new: bool },
}

/// Where `at` is once `count` rows took the place of `old`, or `None` in a row
/// that is gone.
pub(super) fn after_splice(at: ListOffset, old: &Range<usize>, count: usize) -> Option<ListOffset> {
    let item_ix = if at.item_ix < old.start {
        at.item_ix
    } else if at.item_ix >= old.end {
        at.item_ix - old.len() + count
    } else {
        return None;
    };
    Some(ListOffset { item_ix, ..at })
}

impl ScrollerState {
    /// Keeps the scrolls since the last layout, and what stays in place, as
    /// `count` rows take the place of `old`. To be called before the list
    /// hears of it.
    pub(super) fn splice_travel(&mut self, old: &Range<usize>, count: usize) {
        let from = (self.travel).map_or(self.logical_scroll_top(), |travel| travel.from);
        let prepends = *old == (0..0) && count > 0 && self.item_count() > 0;
        self.travel = self.travel.and_then(|travel| {
            Some(Travel {
                from: after_splice(travel.from, old, count)?,
                to: after_splice(travel.to, old, count)?,
                ..travel
            })
        });
        let keeps = if prepends && from.item_ix == 0 && !self.is_following_tail() {
            Some(Keeps::Text)
        } else {
            (self.anchor.filter(|anchor| anchor.top == from)).map(|anchor| anchor.keeps)
        };
        self.anchor = keeps
            .zip(after_splice(from, old, count))
            .map(|(keeps, top)| Anchor { top, keeps });
    }

    /// Lets go of the end of the row at the top: what the row does from here
    /// on, such as opening a step someone presses, goes on below its top.
    pub(super) fn release_end(&mut self) {
        self.anchor
            .take_if(|anchor| matches!(anchor.keeps, Keeps::End { .. }));
    }

    /// Lets go of the end of the row at the top if it is one of those in
    /// `range`, which someone says have changed. A row that was there before
    /// grows at its end, as the output of a command does, and must not push up
    /// what is read above that.
    pub(super) fn release_end_in(&mut self, range: &Range<usize>) {
        self.anchor.take_if(|anchor| {
            range.contains(&anchor.top.item_ix)
                && matches!(anchor.keeps, Keeps::End { new: false, .. })
        });
    }
}

/// Puts the reader where the scrolls since the last layout took them, before
/// the list is laid out at `size`. `padding` is the room above the first row.
/// Returns the rows it drew for that, by index, for the list to take over.
pub(super) fn settle(
    state: &Entity<ScrollerState>,
    size: Size<Pixels>,
    padding: Pixels,
    render_row: &mut impl FnMut(usize, &mut Window, &mut App) -> AnyElement,
    window: &mut Window,
    cx: &mut App,
) -> HashMap<usize, AnyElement> {
    let mut drawn = HashMap::new();
    let (list, travel, anchor) = state.update(cx, |state, _| {
        (
            state.list_state.clone(),
            state.travel.take(),
            state.anchor.take(),
        )
    });
    // Whatever else moved the list since then has the last word.
    let now = list.logical_scroll_top();
    let (from, distance) = (travel.filter(|travel| travel.to == now))
        .map_or((now, px(0.)), |travel| (travel.from, travel.distance));
    let anchor = anchor.filter(|anchor| anchor.top == from && !list.is_following_tail());
    // The rows further down were in view, so the list has their heights.
    if anchor.is_none() && distance >= px(0.) {
        return drawn;
    }

    let mut measure = |index: usize| {
        let mut row = render_row(index, window, cx);
        let space = gpui_kit::size(size.width.into(), AvailableSpace::MinContent);
        let height = row.layout_as_root(space, window, cx).height;
        drawn.insert(index, row);
        height
    };
    // The height the row at the top has now, once measured, and whether the
    // list had none for it.
    let mut entered = None;
    let grew = match anchor.map(|anchor| anchor.keeps) {
        None => px(0.),
        Some(Keeps::Text) => -padding,
        Some(Keeps::End { visible, new }) => {
            let height = measure(from.item_ix);
            entered = Some((height, new));
            (height - visible).max(px(0.)) - from.offset_in_item
        }
    };
    let mut top = now;
    if distance <= px(0.) {
        top = from;
        top.offset_in_item += distance;
    }
    if top.item_ix == from.item_ix {
        top.offset_in_item += grew;
    } else {
        entered = None;
    }
    while top.offset_in_item < px(0.) && top.item_ix > 0 {
        top.item_ix -= 1;
        let new = list.bounds_for_item(top.item_ix).is_none();
        let height = measure(top.item_ix);
        entered = Some((height, new));
        top.offset_in_item += height;
    }
    top.offset_in_item = top.offset_in_item.max(px(0.));
    list.scroll_to(top);

    if let Some((height, new)) = entered {
        let visible = height - top.offset_in_item;
        // Once the end is out of view, the row can change below what is read
        // as well as above it. The list then keeps the row's top in place.
        if visible < size.height {
            let keeps = Keeps::End { visible, new };
            state.update(cx, |state, _| state.anchor = Some(Anchor { top, keeps }));
        }
    }
    drawn
}

#[cfg(test)]
mod tests;
