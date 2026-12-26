//! Keep the thumb and the list in two coordinate systems. An input moves
//! both. Layout can then move the pixel origin under the very same line of
//! text, so it updates only the list side of that correspondence.

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::component::scroll::ScrollbarHandle;
use gpui_kit::*;

use super::ScrollerState;

#[derive(Clone, Copy, Default)]
struct Range {
    top: Pixels,
    max: Pixels,
}

impl Range {
    fn of(list: &ListState) -> Self {
        let max = list.max_offset_for_scrollbar().y;
        Self {
            top: (-list.scroll_px_offset_for_scrollbar().y).clamp(px(0.), max),
            max,
        }
    }

    // Map each side of the current position separately. Both ends of the
    // track still reach their respective ends after a measurement.
    fn map(self, top: Pixels, to: Self) -> Pixels {
        if top < self.top {
            to.top * (top / self.top)
        } else if top > self.top {
            to.top + (to.max - to.top) * ((top - self.top) / (self.max - self.top))
        } else {
            to.top
        }
    }
}

#[derive(Clone, Copy, Default)]
pub(super) struct Position {
    list: Range,
    thumb: Range,
    viewport: Size<Pixels>,
    dragging: bool,
    seed: bool,
    reset: bool,
}

impl Position {
    pub(super) fn rows_changed(mut self, new_page: bool) -> Self {
        self.seed |= new_page;
        self.reset = true;
        self
    }
}

#[derive(Clone)]
pub(super) struct ScrollbarMoves {
    pub(super) list: ListState,
    position: Rc<Cell<Position>>,
    pub(super) moved: Rc<Cell<bool>>,
}

impl ScrollbarMoves {
    pub(super) fn of(state: &ScrollerState) -> Self {
        Self {
            list: state.list_state.clone(),
            position: state.scrollbar.clone(),
            moved: state.scrollbar_moved.clone(),
        }
    }

    pub(super) fn before_layout(&self, size: Size<Pixels>) {
        let mut p = self.position.get();
        if p.viewport != size {
            p.reset = true;
        }
        if p.seed && p.viewport.width == size.width {
            // Give the unvisited rows room on the track. This retains known
            // heights and lays out only the viewport and overdraw as usual.
            self.list.clone().with_uniform_item_height(px(100.));
            p.reset = true;
        }
        p.seed = false;
        if !p.reset && !p.dragging {
            // Wheel and keyboard scrolling have already moved the list.
            let input = Range::of(&self.list);
            p.thumb.top = p.list.map(input.top.min(p.list.max), p.thumb);
        }
        self.position.set(p);
    }

    pub(super) fn after_layout(&self, window: &mut Window, cx: &mut App) {
        let mut p = self.position.get();
        let size = self.list.viewport_bounds().size;
        p.list = Range::of(&self.list);
        // GPUI discards hints on the first layout at a new width. Supply
        // them on the next pass, once the visible rows have real heights.
        if p.viewport.width != size.width && p.list.max > px(0.) {
            p.seed = true;
            let view = window.current_view();
            cx.defer(move |cx| cx.notify(view));
        }
        p.viewport = size;
        if !p.dragging && (p.reset || self.list.is_following_tail() || p.list.top == px(0.)) {
            p.thumb = p.list;
            p.reset = false;
        }
        self.position.set(p);
    }
}

impl ScrollbarHandle for ScrollbarMoves {
    fn viewport_bounds(&self) -> Bounds<Pixels> {
        self.list.viewport_bounds()
    }

    fn offset(&self) -> Point<Pixels> {
        point(px(0.), -self.position.get().thumb.top)
    }

    fn set_offset(&self, offset: Point<Pixels>) {
        let mut p = self.position.get();
        let top = (-offset.y).clamp(px(0.), p.thumb.max);
        // The kit sends the last pointer position again on mouse up.
        if top == p.thumb.top {
            return;
        }
        let target = p.thumb.map(top, p.list);
        self.list.set_offset_from_scrollbar(point(px(0.), -target));
        p.thumb.top = top;
        p.list = Range::of(&self.list);
        self.position.set(p);
        self.moved.set(true);
    }

    fn content_size(&self) -> Size<Pixels> {
        let mut size = self.viewport_bounds().size;
        size.height += self.position.get().thumb.max;
        size
    }

    fn start_drag(&self) {
        let mut p = self.position.get();
        p.dragging = true;
        self.position.set(p);
    }

    fn end_drag(&self) {
        let mut p = self.position.get();
        p.dragging = false;
        self.position.set(p);
    }
}
