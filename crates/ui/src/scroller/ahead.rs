//! Rows laid out before they come into view.
//!
//! The list measures a row up to `LIST_OVERDRAW` before it comes in, and keeps
//! no more of it than its height, so the whole of a long row was laid out twice
//! within a few frames of a scroll: once for that, and again as it came in. A
//! text view keeps what it laid out once it was placed as well, so a row the
//! list only measured is placed here, out of sight, in the next frame: GPUI has
//! the shapes of its lines from the frame before, and the frame it comes in then
//! finds it ready (#1737).

use std::cell::Cell;
use std::ops::Range;
use std::rc::Rc;

use gpui_kit::*;

use super::ScrollerState;
use super::travel::after_splice;

/// Tells whether laying out the row at an index takes long, and lasts once it
/// was placed.
pub(super) type Lasts = dyn Fn(usize) -> bool;

/// How much code a row that is placed ahead lays out in a frame, in bytes. That
/// is some thirty lines, which take several milliseconds in their colors.
const SHARE: usize = 1024;

/// What a row that is placed ahead has laid out in this frame, while it is.
/// Shared, and not written as a global is, since a view that lays something out
/// would then count as changed.
#[derive(Default, Clone)]
struct Turn(Rc<Cell<Option<Placed>>>);

impl Global for Turn {}

#[derive(Default, Clone, Copy)]
struct Placed {
    /// The bytes of code laid out so far.
    code: usize,
    /// Whether some was left for another frame.
    left: bool,
    /// Whether some can only be laid out later, which draws the window again.
    unread: bool,
    /// Whether some took another height than the row was measured with.
    changed: bool,
}

/// Whether a part of a row with `code` bytes of code is to be laid out now. It
/// always is as the row shows. In a row that is placed ahead, a part waits for
/// another frame once this one has had its [`SHARE`].
pub(crate) fn has_room(code: usize, cx: &App) -> bool {
    let Some((turn, mut placed)) = turn(cx) else {
        return true;
    };
    let room = placed.code == 0 || placed.code + code <= SHARE;
    if room {
        placed.code += code.max(1);
    } else {
        placed.left = true;
    }
    turn.0.set(Some(placed));
    room
}

/// Whether the row under way is placed ahead, out of sight.
pub(crate) fn is_placing(cx: &App) -> bool {
    turn(cx).is_some()
}

/// Says that a part of the row under way is not as tall as it was measured, so
/// one that is placed ahead is measured again.
pub(crate) fn height_changed(cx: &App) {
    if let Some((turn, placed)) = turn(cx) {
        let changed = true;
        turn.0.set(Some(Placed { changed, ..placed }));
    }
}

/// Says that a part of the row under way has nothing to lay out yet, as its text
/// is still being parsed, so one that is placed ahead waits for that.
pub(crate) fn await_text(cx: &App) {
    if let Some((turn, placed)) = turn(cx) {
        let unread = true;
        turn.0.set(Some(Placed { unread, ..placed }));
    }
}

fn turn(cx: &App) -> Option<(&Turn, Placed)> {
    let turn = cx.try_global::<Turn>()?;
    Some((turn, turn.0.get()?))
}

/// How many rows from the view one may be to be placed ahead. The list measures
/// none further off as it scrolls, unless they are lower than a line of text.
/// Those a drag or a jump left behind are let go.
const NEAR: usize = 20;

/// The rows of a list to place ahead.
#[derive(Default)]
pub(super) struct Ahead {
    /// Rows the list measured and did not show since.
    waiting: Vec<Waiting>,
}

#[derive(Clone, Copy, PartialEq)]
struct Waiting {
    index: usize,
    /// Whether it could not be laid out the last time ([`await_text`]).
    unread: bool,
}

impl Ahead {
    /// Follows the rows as `count` new ones take the place of `old`.
    pub(super) fn splice(&mut self, old: &Range<usize>, count: usize) {
        self.waiting.retain_mut(|row| {
            let at = ListOffset {
                item_ix: row.index,
                offset_in_item: px(0.),
            };
            let Some(now) = after_splice(at, old, count) else {
                return false;
            };
            row.index = now.item_ix;
            true
        });
    }
}

/// How the list was laid out in a frame.
pub(super) struct Laid {
    /// Where, which it cuts its rows off at.
    pub(super) bounds: Bounds<Pixels>,
    /// How wide its rows are.
    pub(super) row_width: Pixels,
    /// The rows it asked for, to measure or to show.
    pub(super) asked: Vec<usize>,
}

/// Places the nearest of the rows that wait, if it is still out of the list's
/// view, and has those the list asked for in this frame and does not show wait
/// for the next. To be called once the list is `laid` out.
pub(super) fn place(
    state: &Entity<ScrollerState>,
    laid: Laid,
    lasts: &Lasts,
    render_row: &mut impl FnMut(usize, &mut Window, &mut App) -> AnyElement,
    window: &mut Window,
    cx: &mut App,
) {
    let list = state.read(cx).list_state.clone();
    let top = list.logical_scroll_top().item_ix;
    let below = (top..list.item_count())
        .find(|index| {
            let row = list.bounds_for_item(*index);
            row.is_some_and(|row| row.top() >= laid.bounds.bottom())
        })
        .unwrap_or(list.item_count());
    // How many rows from the view, or none in it.
    let distance = |index: usize| match index {
        above if above < top => top - above,
        below_view => (below_view + 1).saturating_sub(below),
    };
    let mut waiting = state.update(cx, |state, _| std::mem::take(&mut state.ahead.waiting));
    // A screen reader hears of each row that is placed, which the window does
    // not take back, and has no use for one out of view.
    if window.is_a11y_active() {
        return;
    }
    waiting.retain(|row| (1..=NEAR).contains(&distance(row.index)));
    let mut asked = laid.asked;
    let nearest = (0..waiting.len()).min_by_key(|at| {
        let row = waiting[*at];
        (row.unread, distance(row.index))
    });
    if let Some(nearest) = nearest {
        let index = waiting.swap_remove(nearest).index;
        let turn = cx.default_global::<Turn>().clone();
        turn.0.set(Some(Placed::default()));
        place_row(index, laid.bounds, laid.row_width, render_row, window, cx);
        let placed = turn.0.take().unwrap_or_default();
        if placed.changed {
            list.remeasure_items(index..index + 1);
            window.request_animation_frame();
        }
        if placed.left || placed.unread {
            let unread = placed.unread;
            waiting.push(Waiting { index, unread });
        }
        // Measured anew before that, it needs no second turn.
        asked.retain(|asked| *asked != index);
    }
    for index in asked {
        let known = waiting.iter().any(|row| row.index == index);
        if distance(index) > 0 && lasts(index) && !known {
            let unread = false;
            waiting.push(Waiting { index, unread });
        }
    }
    if waiting.iter().any(|row| !row.unread) {
        window.request_animation_frame();
    }
    state.update(cx, |state, _| state.ahead.waiting = waiting);
}

/// Lays the row at `index` out, `width` wide, and places it right above the view
/// in `bounds`, with nothing of the frame knowing of it.
fn place_row(
    index: usize,
    bounds: Bounds<Pixels>,
    width: Pixels,
    render_row: &mut impl FnMut(usize, &mut Window, &mut App) -> AnyElement,
    window: &mut Window,
    cx: &mut App,
) {
    let mut row = render_row(index, window, cx);
    let space = size(width.into(), AvailableSpace::MinContent);
    let height = row.layout_as_root(space, window, cx).height;
    let place = bounds.origin - point(px(0.), height);
    // An error has the window take back all it was told.
    let _ = window.transact(|window| {
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            row.prepaint_at(place, window, cx);
        });
        Err::<(), ()>(())
    });
    let _ = window.take_autoscroll();
}

#[cfg(test)]
mod tests;
