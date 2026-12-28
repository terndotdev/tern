//! Keep the thumb and the list in two coordinate systems. An input moves
//! both. Layout can then move the pixel origin under the very same line of
//! text, so it updates only the list side of that correspondence.
//!
//! Where only the end of a whole is loaded, the thumb stands for all of it.
//! Its place is then the reader's in the whole, whatever moved the list.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Instant;

use gpui_kit::component::scroll::ScrollbarHandle;
use gpui_kit::*;

use super::{RowEstimate, ScrollerState, drag::Drag, whole::Whole};

#[derive(Clone, Copy, Default)]
pub(super) struct Range {
    pub(super) top: Pixels,
    pub(super) max: Pixels,
}

impl Range {
    fn of(list: &ListState) -> Self {
        let max = list.max_offset_for_scrollbar().y;
        Self {
            top: (-list.scroll_px_offset_for_scrollbar().y).clamp(px(0.), max),
            max,
        }
    }

    // Rows measured during startup can differ by a few lines between
    // frames. Give identical painted thumbs the same travel from the tail.
    // Below the kit's 48px minimum, travel is already fixed.
    fn at_tail(self, height: Pixels) -> Self {
        if self.max <= px(0.) || self.top != self.max {
            return self;
        }
        let length = (height * (height / (height + self.max))).round();
        if length < px(48.) || length >= height {
            return self;
        }
        let max = height * (height / length - 1.);
        Self { top: max, max }
    }

    // The shorter thumb of a list that now reaches to `max`, with its top edge
    // still where the kit draws it. The thumb takes its share of the track,
    // 48px at least, and its top moves over the rest.
    fn extended(self, max: Pixels, height: Pixels) -> Self {
        let travel = |max| height - (height * (height / (height + max))).max(px(48.));
        if travel(max) <= px(0.) {
            return self;
        }
        Self {
            top: max * (self.top / self.max) * (travel(self.max) / travel(max)),
            max,
        }
    }

    // Map each side of the current position separately. Both ends of the
    // track still reach their respective ends after a measurement.
    pub(super) fn map(self, top: Pixels, to: Self) -> Pixels {
        if top < self.top {
            to.top * (top / self.top)
        } else if top > self.top {
            to.top + (to.max - to.top) * ((top - self.top) / (self.max - self.top))
        } else {
            to.top
        }
    }
}

#[derive(Default)]
pub(super) struct Position {
    list: Range,
    thumb: Range,
    viewport: Size<Pixels>,
    dragging: bool,
    cancelled: bool,
    cancellation: Option<(Subscription, Subscription)>,
    pub(super) paging: super::paging::Paging,
    pending: Option<Range>,
    drag: Option<Drag>,
    first: usize,
    seed: bool,
    /// Whether a request for an older page waits for `seed`.
    waiting: bool,
    reset: bool,
    keep_thumb: bool,
    whole: Option<Whole>,
    /// How high a part of the whole is, by the rows there were as the list got
    /// its width, so the thumb keeps its length as pages land.
    part: Option<Pixels>,
    /// How many parts the viewport shows at the end.
    screen: f32,
    /// The place in the whole the thumb was moved to, for as long as it is held
    /// or that place is not loaded.
    target: Option<f32>,
}

impl Position {
    pub(super) fn cancel(&mut self) {
        self.cancelled |= self.dragging;
        self.cancellation = None;
        self.dragging = false;
        self.pending = None;
        self.drag = None;
        self.first = 0;
        self.target = None;
        self.paging = Default::default();
    }

    /// Lets go of a place that is not loaded yet.
    pub(super) fn stay(&mut self) {
        if !self.dragging {
            self.target = None;
            self.cancellation = None;
        }
    }

    pub(super) fn is_seeking(&self) -> bool {
        let above = self.whole.as_ref().map_or(0., Whole::above);
        self.target.is_some_and(|target| target < above)
    }

    pub(super) fn set_parts(&mut self, rows: usize, above: usize, held: usize) {
        if let Some(whole) = &mut self.whole {
            let before = whole.total();
            whole.tell(above, held);
            if whole.total() < before {
                // The turns a rewind left can be of other heights.
                self.part = None;
            }
        } else if above > 0 && rows > 0 {
            self.whole = Some(Whole::new(rows, above, held));
            self.part = None;
        }
        if above + held == 0 {
            self.whole = None;
            self.stay();
        }
    }

    pub(super) fn splice(&mut self, old: std::ops::Range<usize>, count: usize, rows: usize) {
        if rows == 0 {
            self.whole = None;
            self.stay();
        } else if let Some(whole) = &mut self.whole {
            whole.splice(old, count);
        }
    }

    pub(super) fn forget(&mut self, rows: std::ops::Range<usize>) {
        if let Some(whole) = &mut self.whole {
            whole.forget(rows);
        }
    }

    pub(super) fn rows_changed(&mut self, new_page: bool, prepend: usize) {
        if self.dragging && prepend > 0 {
            self.first += prepend;
        } else {
            self.drag = None;
            if new_page {
                self.first = 0;
            }
        }
        // A wheel can request a page well before the top. Its arrival makes
        // the thumb shorter, but never moves it against the wheel.
        self.keep_thumb = prepend > 0
            && !self.dragging
            && self.thumb.top > px(0.)
            && self.thumb.top < self.thumb.max;
        self.seed |= new_page;
        self.reset = true;
    }

    /// Whether to ask for an older page now. The rows of a page that just
    /// landed count for nothing above the reader until a layout gives them
    /// room, so the wheel's request waits for it. A drag has its own limit.
    pub(super) fn take_request(&mut self, near: bool) -> bool {
        if self.whole.is_some() && (self.dragging || self.target.is_some()) {
            return self.is_seeking();
        }
        let wanted = self.paging.take_request(near);
        self.waiting = wanted && self.seed && !self.dragging;
        wanted && !self.waiting
    }
}

#[derive(Clone)]
pub(super) struct ScrollbarMoves {
    pub(super) list: ListState,
    position: Rc<RefCell<Position>>,
    pub(super) moved: Rc<Cell<bool>>,
    scrolls: Rc<Cell<usize>>,
}

impl ScrollbarMoves {
    pub(super) fn of(state: &ScrollerState) -> Self {
        Self {
            list: state.list_state.clone(),
            position: state.scrollbar.clone(),
            moved: state.scrollbar_moved.clone(),
            scrolls: state.scrolls.clone(),
        }
    }

    fn scrolled(&self) {
        self.moved.set(true);
        self.scrolls.set(self.scrolls.get() + 1);
    }

    pub(super) fn advance(&self, state: &Entity<ScrollerState>, window: &mut Window, cx: &mut App) {
        let mut p = self.position.borrow_mut();
        if (p.dragging || p.is_seeking()) && p.cancellation.is_none() {
            let source = window.window_handle();
            let weak = state.downgrade();
            let escape = cx.intercept_keystrokes(move |event, window, cx| {
                if window.window_handle() == source && event.keystroke.key == "escape" {
                    let _ = weak.update(cx, |state, cx| {
                        state.cancel_drag();
                        cx.notify();
                    });
                    cx.stop_propagation();
                }
            });
            let activation = state.update(cx, |_, cx| {
                cx.observe_window_activation(window, |state, window, cx| {
                    if !window.is_window_active() && state.scrollbar.borrow().dragging {
                        state.cancel_drag();
                        cx.notify();
                    }
                })
            });
            p.cancellation = Some((escape, activation));
        }
        if p.whole.is_none() && p.dragging && p.first > 0 && p.paging.advance(window, cx) {
            // Rebase the next move at the newly loaded top. Ordinary
            // prepends keep the original drag map and the line in place.
            p.first = 0;
            p.drag = None;
            self.list.scroll_to(ListOffset {
                item_ix: 0,
                offset_in_item: px(0.),
            });
            self.scrolled();
        }
    }

    pub(super) fn before_layout(
        &self,
        size: Size<Pixels>,
        padding: Pixels,
        estimate: Option<&RowEstimate>,
        mut height: impl FnMut(usize) -> Pixels,
    ) {
        let mut p = self.position.borrow_mut();
        if p.viewport != size {
            p.keep_thumb = false;
            p.drag = None;
            p.reset = true;
        }
        if p.seed && p.viewport.width == size.width {
            // Give the unvisited rows room on the track. This retains known
            // heights and lays out only the viewport and overdraw as usual.
            self.list.clone().with_uniform_item_height(px(100.));
            p.reset = true;
        }
        p.seed = false;
        if let Some(whole) = &mut p.whole {
            whole.estimate(size.width, estimate);
            self.seek_whole(&mut p, height);
            return;
        }
        let pending = p.pending.take();
        let top = p.thumb.top;
        let first = p.first;
        if let Some(from) = pending
            && p.drag.is_none()
            && first < self.list.item_count()
        {
            p.drag = Some(Drag::new(
                &self.list,
                from,
                first,
                size.width,
                estimate,
                &mut height,
            ));
        }
        if top == p.thumb.max || (top == px(0.) && first == 0) {
            if pending.is_some() {
                let end = if top == px(0.) {
                    px(0.)
                } else {
                    self.list.max_offset_for_scrollbar().y
                };
                self.list.set_offset_from_scrollbar(point(px(0.), -end));
            }
        } else if let Some(drag) = &p.drag
            && (pending.is_some() || p.dragging)
        {
            // A long Markdown answer can finish parsing while the pointer
            // rests. Keep the same fraction of that row under the thumb.
            drag.seek(&self.list, top, first, padding, &mut height);
        }
        if pending.is_none() && !p.reset && !p.dragging {
            // Wheel and keyboard scrolling have already moved the list.
            let input = Range::of(&self.list);
            p.thumb.top = p.list.map(input.top.min(p.list.max), p.thumb);
        }
    }

    /// `width` is the rows' own, as in `before_layout`. Returns whether a
    /// request for an older page waited for this layout.
    pub(super) fn after_layout(&self, width: Pixels, window: &mut Window, cx: &mut App) -> bool {
        let mut p = self.position.borrow_mut();
        let size = size(width, self.list.viewport_bounds().size.height);
        p.list = Range::of(&self.list);
        // GPUI discards hints on the first layout at a new width. Supply
        // them on the next pass, once the visible rows have real heights.
        if p.viewport.width != size.width && p.list.max > px(0.) {
            p.seed = true;
            let view = window.current_view();
            cx.defer(move |cx| cx.notify(view));
        }
        let before = std::mem::replace(&mut p.viewport, size);
        if !p.dragging {
            p.drag = None;
            p.first = 0;
        }
        if p.whole.is_some() {
            self.show_whole(&mut p, before);
            return !p.seed && std::mem::take(&mut p.waiting);
        }
        if std::mem::take(&mut p.keep_thumb) && !p.dragging {
            // Rows that turned out lower than their hints do not make the
            // thumb longer on the way up.
            let max = p.list.max.max(p.thumb.max);
            p.thumb = p.thumb.extended(max, size.height);
            p.reset = false;
        }
        if !p.dragging && (p.reset || self.list.is_following_tail() || p.list.top == px(0.)) {
            p.thumb = p.list.at_tail(size.height);
            p.reset = false;
        }
        !p.seed && std::mem::take(&mut p.waiting)
    }

    /// Moves the list to where the thumb was put, once that is loaded. Until
    /// then the reader stays.
    fn seek_whole(&self, p: &mut Position, mut height: impl FnMut(usize) -> Pixels) {
        let Some(whole) = &p.whole else {
            return;
        };
        let moved = p.pending.take().is_some();
        if moved {
            let share = p.thumb.top / p.thumb.max;
            p.target = Some((whole.total() - p.screen) * share);
        }
        let Some(target) = p.target else {
            return;
        };
        let at_end = (moved || p.dragging) && p.thumb.top == p.thumb.max;
        let row = whole.find(target);
        if at_end || row.is_some_and(|(row, _)| row >= self.list.item_count()) {
            let end = self.list.max_offset_for_scrollbar().y;
            self.list.set_offset_from_scrollbar(point(px(0.), -end));
        } else if let Some((row, fraction)) = row {
            self.list.scroll_to(ListOffset {
                item_ix: row,
                offset_in_item: (height(row) * fraction * 64.).round() / 64.,
            });
        } else {
            return;
        }
        p.stay();
    }

    /// Puts the thumb at the reader's place in the whole. One that is held or
    /// waits for its place to load stays there. The viewport was `before` until
    /// this layout.
    fn show_whole(&self, p: &mut Position, before: Size<Pixels>) {
        let Some(whole) = &p.whole else {
            return;
        };
        let height = p.viewport.height;
        let top = self.list.logical_scroll_top();
        let at_end = self.list.is_following_tail()
            || self.list.is_scrolled_to_end() == Some(true)
            || top.item_ix >= self.list.item_count();
        let row = self.list.bounds_for_item(top.item_ix);
        let fraction = row.map_or(0., |row| top.offset_in_item / row.size.height.max(px(1.)));
        let place = whole.place(top.item_ix, fraction.clamp(0., 1.));
        let total = whole.total();
        if at_end {
            p.screen = total - place;
        } else if p.part.is_none() {
            p.screen = whole.last(height);
        } else if before.height != height {
            p.screen *= whole.last(height) / whole.last(before.height).max(f32::EPSILON);
        }
        if before.width != p.viewport.width {
            p.part = None;
        }
        let part = *p.part.get_or_insert_with(|| whole.height() / total);
        if p.dragging {
            return;
        }
        let all_shows = whole.above() == 0. && self.list.max_offset_for_scrollbar().y <= px(0.);
        let max = if all_shows {
            px(0.)
        } else {
            (part * total - height).max(px(1.))
        };
        let last = (total - p.screen).max(f32::EPSILON);
        let share = match p.target {
            Some(target) => target / last,
            None if at_end => 1.,
            None => place / last,
        };
        p.thumb = Range {
            top: max * share.clamp(0., 1.),
            max,
        };
    }
}

impl ScrollbarHandle for ScrollbarMoves {
    fn viewport_bounds(&self) -> Bounds<Pixels> {
        self.list.viewport_bounds()
    }

    fn offset(&self) -> Point<Pixels> {
        point(px(0.), -self.position.borrow().thumb.top)
    }

    fn set_offset(&self, offset: Point<Pixels>) {
        let mut p = self.position.borrow_mut();
        if p.cancelled {
            return;
        }
        let top = (-offset.y).clamp(px(0.), p.thumb.max);
        // The kit sends the last pointer position again on mouse up.
        if (top - p.thumb.top).abs() <= p.thumb.max * f32::EPSILON {
            return;
        }
        // Resolve the latest motion in layout, where row sizes are available.
        let from = p.thumb;
        if p.dragging && p.whole.is_none() {
            p.paging.moved(from.top, top, from.max, Instant::now());
        }
        p.pending.get_or_insert(from);
        p.thumb.top = top;
        self.scrolled();
    }

    fn content_size(&self) -> Size<Pixels> {
        let mut size = self.viewport_bounds().size;
        size.height += self.position.borrow().thumb.max;
        size
    }

    fn start_drag(&self) {
        let mut p = self.position.borrow_mut();
        p.dragging = true;
        p.cancelled = false;
        p.paging.start();
        p.first = 0;
        p.drag = None;
    }

    fn end_drag(&self) {
        let mut p = self.position.borrow_mut();
        p.dragging = false;
        p.cancelled = false;
        p.cancellation = None;
        p.paging = Default::default();
    }
}

#[cfg(test)]
mod tests;
