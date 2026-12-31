//! A virtual list of messages that follows its newest row, as gpui-kit's
//! `MessageScroller`, without the rubber band at its ends.
//!
//! `MessageScroller` wraps its list in `ScrollBounce`, which takes the wheel
//! from the list, scrolls it through the scrollbar's handle and stretches
//! the list past its ends. Pushing past the newest row moved the whole list
//! and sprang it back, and scrolling up from the newest row went through the
//! scrollbar's path instead of the list's own. Upstream's timeline does not
//! bounce (`overscroll-y-contain` in `MessagesTimeline.tsx`,
//! `overscroll-behavior: none` in `index.css`), so this list scrolls itself,
//! as GPUI's list does, and stops at its ends. The rest follows
//! `MessageScroller`: the same state, the same rows, the same jump button
//! and the kit's scrollbar over the list.

pub(crate) mod ahead;
mod bottom_anchored;
mod drag;
mod paging;
mod scrollbar;
mod travel;
mod whole;

use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::base::motion::{Transition, transition};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::scroll::Scrollbar;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, IconName, StyledExt as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use ahead::{Ahead, Lasts};
use scrollbar::ScrollbarMoves;
use travel::{Anchor, Travel};

/// How far past the viewport rows are laid out, as `MessageScroller`'s.
const LIST_OVERDRAW: Pixels = px(400.);
/// How long the jump button takes to show or hide.
const JUMP_BUTTON_TRANSITION: Duration = Duration::from_millis(200);

/// The list's scroll position and rows, which the views that own the rows
/// keep told of every change.
pub struct ScrollerState {
    list_state: ListState,
    /// The last viewport size where the rows filled the slot. Row changes
    /// invalidate it so a conversation that shrinks can anchor again.
    overflowing_size: Option<Size<Pixels>>,
    /// Whether the rows left room above them at the last layout. Row changes
    /// clear it until the rows are laid out again.
    falls_short: bool,
    /// A row to bring `margin` below the top once the row before it is
    /// measured, and the frames left to wait for that.
    pending: Option<(usize, Pixels, u8)>,
    /// Set when the scrollbar moved the list, which the list's scroll
    /// handler does not hear of.
    scrollbar_moved: Rc<Cell<bool>>,
    /// How many times the list was scrolled, by any means.
    scrolls: Rc<Cell<usize>>,
    scrollbar: Rc<RefCell<scrollbar::Position>>,
    row_width: Pixels,
    /// How far a wheel or a trackpad scrolled since the last layout.
    travel: Option<Travel>,
    /// What stays in place at the top though its row changes.
    anchor: Option<Anchor>,
    /// Set when the list took a wheel event.
    wheeled: Rc<Cell<bool>>,
    /// The rows to lay out before they come into view.
    ahead: Ahead,
}

impl ScrollerState {
    /// A list of `item_count` rows that follows its newest row.
    pub fn new(item_count: usize, cx: &mut Context<Self>) -> Self {
        // Measure only the rows near the screen. Measuring
        // every row as it arrives (`measure_all`) kept the thumb steady, but
        // in a release build the list's layout took up to 20ms a frame while
        // a long answer streamed in, against 4ms without it, and up to 88ms
        // on a resize with 600 rows loaded (#1247).
        let list_state = ListState::new(item_count, ListAlignment::Top, LIST_OVERDRAW);
        list_state.set_follow_mode(FollowMode::Tail);
        let weak_state = cx.weak_entity();
        // The list scrolls while it holds its own state, so its observers
        // hear of it once that is let go.
        let wheeled = Rc::new(Cell::new(false));
        let took = wheeled.clone();
        list_state.set_scroll_handler(move |_, _, cx| {
            took.set(true);
            let weak_state = weak_state.clone();
            cx.defer(move |cx| {
                let _ = weak_state.update(cx, |state, cx| {
                    state.scrollbar.borrow_mut().paging.wheel();
                    cx.notify();
                });
            });
        });
        Self {
            list_state,
            overflowing_size: None,
            falls_short: false,
            pending: None,
            scrollbar_moved: Rc::default(),
            scrolls: Rc::default(),
            scrollbar: Rc::default(),
            row_width: px(0.),
            travel: None,
            anchor: None,
            wheeled,
            ahead: Ahead::default(),
        }
    }

    pub fn item_count(&self) -> usize {
        self.list_state.item_count()
    }

    /// Whether the reader scrolled away from the newest row.
    pub fn is_scrolled_up(&self) -> bool {
        self.list_state.max_offset_for_scrollbar().y > px(0.)
            && !self.list_state.is_following_tail()
            && !self.list_state.is_scrolled_to_end().unwrap_or(false)
    }

    pub fn is_following_tail(&self) -> bool {
        self.list_state.is_following_tail()
    }

    /// Whether the rows, as last laid out, did not fill the viewport, so
    /// there is nothing to scroll. Observers hear when it turns true.
    pub fn falls_short(&self) -> bool {
        self.falls_short
    }

    /// Whether a scroll calls for one more page. Ask only when no page
    /// is in flight, so a burst of wheel events makes one request. Observers
    /// hear when to ask again after a page that landed was laid out.
    pub fn take_older_request(&self) -> bool {
        if self.falls_short {
            return true;
        }
        let distance = -self.list_state.scroll_px_offset_for_scrollbar().y;
        let near = !self.is_following_tail() && distance <= self.viewport().size.height * 2.;
        self.scrollbar.borrow_mut().take_request(near)
    }

    /// Says that the rows are the last `held` of parts of about the same size,
    /// such as the turns of a conversation, with `above` more before them that
    /// are not loaded. The scrollbar then stands for all of them. To be told
    /// again whenever the rows change. It stands for the rows alone while none
    /// were ever missing.
    pub fn set_parts(&mut self, above: usize, held: usize) {
        let rows = self.item_count();
        self.scrollbar.borrow_mut().set_parts(rows, above, held);
    }

    /// Whether the scrollbar was moved to a place that is not loaded yet, and
    /// pages load up to it.
    pub fn is_seeking(&self) -> bool {
        self.scrollbar.borrow().is_seeking()
    }

    /// Stop an outstanding gesture when its conversation goes away.
    pub fn cancel_drag(&self) {
        self.scrollbar.borrow_mut().cancel();
    }

    /// Forgets the rows' extent, which the next layout measures again.
    fn rows_changed(&mut self) {
        self.overflowing_size = None;
        self.falls_short = false;
    }

    /// Keeps the current scroll anchor when a disclosure is about to grow a row.
    /// Following resumes when the list reaches its end again.
    pub fn pause_following_tail(&self) {
        self.list_state.pause_following_tail();
    }

    /// How many times the reader or the app scrolled the list so far. Rows
    /// that come, go or change around the reader do not count, nor does a
    /// scroll past an end.
    pub fn scrolls(&self) -> usize {
        self.scrolls.get()
    }

    fn scrolled(&self) {
        self.scrolls.set(self.scrolls.get() + 1);
        self.scrollbar.borrow_mut().stay();
    }

    /// The row at the top of the viewport and how far into it the list is.
    pub fn logical_scroll_top(&self) -> ListOffset {
        self.list_state.logical_scroll_top()
    }

    /// Replaces `old_range` with `count` new rows, or returns `false` for a
    /// range outside the list.
    pub fn splice(
        &mut self,
        old_range: Range<usize>,
        count: usize,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.valid_range(&old_range) {
            return false;
        }
        let neighbor = old_range.start.checked_sub(1);
        let touches_start = old_range.start == 0;
        if let Some((index, margin, frames)) = self.pending {
            if old_range.end <= index {
                self.pending = Some((index - old_range.len() + count, margin, frames));
            } else if old_range.start <= index {
                self.pending = None;
            }
        }
        self.rows_changed();
        self.splice_travel(&old_range, count);
        self.ahead.splice(&old_range, count);
        let prepend = old_range == (0..0) && count > 0 && self.item_count() > 0;
        let new_page = touches_start && count > 0;
        self.list_state.splice(old_range.clone(), count);
        let mut scrollbar = self.scrollbar.borrow_mut();
        scrollbar.rows_changed(new_page, if prepend { count } else { 0 });
        scrollbar.splice(old_range, count, self.list_state.item_count());
        drop(scrollbar);
        // Every row but the last keeps room below it, and the first room
        // above it, so the rows next to the change measure again.
        if let Some(last) = self.list_state.item_count().checked_sub(1) {
            self.list_state.remeasure_items(last..last + 1);
            if let Some(neighbor) = neighbor.filter(|neighbor| *neighbor != last) {
                self.list_state.remeasure_items(neighbor..neighbor + 1);
            }
        }
        if touches_start {
            for index in [0, count] {
                if index < self.list_state.item_count() {
                    self.list_state.remeasure_items(index..index + 1);
                }
            }
        }
        cx.notify();
        true
    }

    /// Measures every row again.
    pub fn remeasure(&mut self, cx: &mut Context<Self>) {
        self.rows_changed();
        self.release_end();
        self.list_state.remeasure();
        self.scrollbar.borrow_mut().forget(0..self.item_count());
        cx.notify();
    }

    /// Measures the rows in `range` again, or returns `false` for a range
    /// outside the list.
    pub fn remeasure_items(&mut self, range: Range<usize>, cx: &mut Context<Self>) -> bool {
        if !self.valid_range(&range) {
            return false;
        }
        self.rows_changed();
        self.release_end_in(&range);
        self.list_state.remeasure_items(range.clone());
        self.scrollbar.borrow_mut().forget(range);
        cx.notify();
        true
    }

    /// Scrolls `distance` further down, or up when negative, as a wheel over the
    /// list does: no further than the rows reach.
    pub fn scroll_by(&mut self, distance: Pixels, cx: &mut Context<Self>) {
        self.pending = None;
        let left = self.list_state.max_offset_for_scrollbar().y
            + self.list_state.scroll_px_offset_for_scrollbar().y;
        let distance = distance.min(left.max(px(0.)));
        let top = self.logical_scroll_top();
        let (from, before) = match self.travel.take() {
            Some(travel) if travel.to == top => (travel.from, travel.distance),
            _ => (top, px(0.)),
        };
        self.list_state.scroll_by(distance);
        self.travel = Some(Travel {
            from,
            distance: before + distance,
            to: self.logical_scroll_top(),
        });
        if self.logical_scroll_top() != top {
            self.scrolled();
        }
        if distance < px(0.) {
            self.scrollbar.borrow_mut().paging.wheel();
        }
        cx.notify();
    }

    /// Scrolls by the wheel's `delta` from `from`, where the reader was before
    /// the list took the same event. The list counts from the number its top
    /// row had at the last layout, which is another row's once rows came or
    /// went, so the reader would jump there. A row that
    /// [`Self::scroll_to_item_below`] brings into view gets there first.
    fn wheel(&mut self, from: ListOffset, delta: Pixels, cx: &mut Context<Self>) {
        if self.wheeled.take() && !self.is_following_tail() {
            self.list_state.scroll_to(from);
            if self.pending.is_none() {
                self.scroll_by(-delta, cx);
            }
        }
    }

    /// Scrolls the row at `index` to the top, if it exists.
    pub fn scroll_to_item(&mut self, index: usize, cx: &mut Context<Self>) -> bool {
        self.pending = None;
        if index >= self.list_state.item_count() {
            return false;
        }
        self.list_state.scroll_to(ListOffset {
            item_ix: index,
            offset_in_item: px(0.),
        });
        self.scrolled();
        cx.notify();
        true
    }

    /// Scrolls the row at `index` to `margin` below the top, as upstream's
    /// `scrollToIndex` with a `viewOffset`. The list cannot start above its
    /// top row, so the row before it goes to the top first and, once it is
    /// measured, the list scrolls into it.
    pub fn scroll_to_item_below(&mut self, index: usize, margin: Pixels, cx: &mut Context<Self>) {
        if index >= self.list_state.item_count() {
            return;
        }
        let Some(before) = index.checked_sub(1) else {
            self.pending = None;
            self.scroll_to_item(index, cx);
            return;
        };
        self.list_state.scroll_to(ListOffset {
            item_ix: before,
            offset_in_item: px(0.),
        });
        self.pending = Some((index, margin, 8));
        self.scrolled();
        cx.notify();
    }

    /// Whether a scroll that [`Self::scroll_to_item_below`] started has not
    /// settled yet.
    pub fn is_positioning(&self) -> bool {
        self.pending.is_some()
    }

    /// Where the row at `index` was last laid out, if it is measured and not
    /// above the top of the view: a row below the view has bounds too, so
    /// whether it is in view is whether they meet [`Self::viewport`].
    pub fn item_bounds(&self, index: usize) -> Option<Bounds<Pixels>> {
        self.list_state.bounds_for_item(index)
    }

    /// Width inside the row padding, available even while laying out the list.
    pub fn row_width(&self) -> Pixels {
        self.row_width
    }

    /// The list's viewport on screen.
    pub fn viewport(&self) -> Bounds<Pixels> {
        self.list_state.viewport_bounds()
    }

    /// The row the reader is at, where the list last laid the rows out: the
    /// first that reaches past a line [`READING_INSET`] below the top of the
    /// viewport, or the last row once the list shows its end. `None` while
    /// the list cannot tell, before it lays out the rows it was told changed,
    /// or while it waits to lay out its newest row.
    pub fn reading_row(&self) -> Option<usize> {
        let viewport = self.list_state.viewport_bounds();
        if viewport.size.height <= px(0.) {
            return None;
        }
        reading_row(
            self.list_state.logical_scroll_top().item_ix,
            self.list_state.item_count(),
            viewport.top() + READING_INSET,
            viewport.bottom(),
            |row| {
                self.list_state
                    .bounds_for_item(row)
                    .map(|bounds| bounds.bottom())
            },
        )
    }

    /// Finishes a scroll [`Self::scroll_to_item_below`] started, once the row
    /// before its row is measured. Returns whether it waits for another frame.
    fn settle(&mut self) -> bool {
        let Some((index, margin, frames)) = self.pending else {
            return false;
        };
        let before = index - 1;
        if index >= self.list_state.item_count() {
            self.pending = None;
            return false;
        }
        match self.list_state.bounds_for_item(before) {
            Some(bounds) => {
                self.pending = None;
                self.list_state.scroll_to(ListOffset {
                    item_ix: before,
                    offset_in_item: (bounds.size.height - margin).max(px(0.)),
                });
                false
            }
            None if frames > 0 => {
                self.pending = Some((index, margin, frames - 1));
                true
            }
            None => {
                self.pending = None;
                self.list_state.scroll_to(ListOffset {
                    item_ix: index,
                    offset_in_item: px(0.),
                });
                false
            }
        }
    }

    /// Follows the newest row again and scrolls to it.
    pub fn scroll_to_end(&mut self, cx: &mut Context<Self>) {
        self.pending = None;
        self.list_state.set_follow_mode(FollowMode::Tail);
        self.list_state.scroll_to_end();
        self.scrolled();
        cx.notify();
    }

    fn valid_range(&self, range: &Range<usize>) -> bool {
        range.start <= range.end && range.end <= self.list_state.item_count()
    }
}

/// How far below the top of the viewport the row being read is taken from,
/// so a row with only its last few pixels left on screen no longer counts.
/// Upstream's minimap reads its current turn a target offset of 24px and a
/// pixel of rounding down the screen.
pub const READING_INSET: Pixels = px(25.);

/// The row being read, with `top` the row at the top of the viewport and
/// `row_bottom` where each row ends, or `None` for a row the list has not
/// measured since it last changed: the last row while it ends on screen,
/// by `bottom` and a pixel of rounding, else the first from `top` that ends
/// below `line`.
fn reading_row(
    top: usize,
    rows: usize,
    line: Pixels,
    bottom: Pixels,
    row_bottom: impl Fn(usize) -> Option<Pixels>,
) -> Option<usize> {
    let last = rows.checked_sub(1)?;
    if top > last {
        return None;
    }
    if row_bottom(last).is_some_and(|end| end <= bottom + px(1.)) {
        return Some(last);
    }
    let mut row = top;
    loop {
        if row == last || row_bottom(row)? > line {
            return Some(row);
        }
        row += 1;
    }
}

/// Tells about how high a row is at a width.
pub type HeightAt = Box<dyn Fn(Pixels) -> Pixels>;

/// Reads the row at an index for that.
type RowEstimate = dyn Fn(usize) -> HeightAt;

/// Draws the row at an index.
type RowRenderer = Box<dyn FnMut(usize, &mut Window, &mut App) -> AnyElement + 'static>;

/// The list itself, with a button that jumps back to the newest row while
/// the reader is away from it.
#[derive(IntoElement)]
pub struct Scroller {
    id: ElementId,
    state: Entity<ScrollerState>,
    renderer: RowRenderer,
    estimate: Option<Box<RowEstimate>>,
    lasts: Box<Lasts>,
    gutter: Rems,
    beside: Pixels,
    style: StyleRefinement,
    jump_button_label: SharedString,
}

impl Scroller {
    pub fn new<E: IntoElement>(
        id: impl Into<ElementId>,
        state: Entity<ScrollerState>,
        mut renderer: impl FnMut(usize, &mut Window, &mut App) -> E + 'static,
    ) -> Self {
        Self {
            id: id.into(),
            state,
            estimate: None,
            lasts: Box::new(|_| false),
            gutter: rems(0.75),
            beside: px(0.),
            renderer: Box::new(move |index, window, cx| {
                renderer(index, window, cx).into_any_element()
            }),
            style: StyleRefinement::default(),
            jump_button_label: "Jump to latest".into(),
        }
    }

    /// Approximate the height of an unvisited row without rendering it.
    /// `estimate` reads the row at an index and gives what tells its height at
    /// a width. It reads each row once as a drag first moves, and in a list
    /// that holds the end of a whole, once until the row changes. What it
    /// gives is asked at every new width, so it has to be quick.
    pub fn estimate_heights(mut self, estimate: impl Fn(usize) -> HeightAt + 'static) -> Self {
        self.estimate = Some(Box::new(estimate));
        self
    }

    /// Lays the rows for which `lasts` holds out in full once they are close to
    /// the view, a row a frame, so they need not be as they come in. That is
    /// for long rows of text views whose states outlast the frame, since those
    /// keep what they laid out: any other row would only be laid out once more.
    pub fn ready_ahead(mut self, lasts: impl Fn(usize) -> bool + 'static) -> Self {
        self.lasts = Box::new(lasts);
        self
    }

    /// The room at each side of the rows, 0.75rem unless set.
    pub fn gutter(mut self, gutter: Rems) -> Self {
        self.gutter = gutter;
        self
    }

    /// Keeps `beside` free of the rows and the jump button at the list's
    /// right, for what shows over it there. The scrollbar stays at the edge.
    pub fn room_beside(mut self, beside: Pixels) -> Self {
        self.beside = beside;
        self
    }

    /// What the jump button's tooltip says.
    pub fn jump_button_label(mut self, label: impl Into<SharedString>) -> Self {
        self.jump_button_label = label.into();
        self
    }
}

impl Styled for Scroller {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for Scroller {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let id = self.id.clone();
        // A row brought below the top waits for the row before it to be
        // measured, which takes a frame.
        if self.state.update(cx, |state, _| state.settle()) {
            window.request_animation_frame();
        }
        // The scrollbar redraws the view it moved the list in; the state's
        // observers hear of it once the frame is drawn, as they hear of a
        // wheel scroll.
        let scrollbar = ScrollbarMoves::of(self.state.read(cx));
        scrollbar.advance(&self.state, window, cx);
        if scrollbar.moved.take() {
            let state = self.state.downgrade();
            cx.defer(move |cx| {
                let _ = state.update(cx, |_, cx| cx.notify());
            });
        }
        let scrolled_up = self.state.read(cx).is_scrolled_up();
        let jump_visibility = transition(
            (id.clone(), "jump-button-visibility"),
            if scrolled_up { 1. } else { 0. },
            Transition::new(JUMP_BUTTON_TRANSITION),
            window,
            cx,
        );
        let mut renderer = self.renderer;
        // Read outside the rows, which the list renders while it holds its
        // state.
        let item_count = self.state.read(cx).item_count();
        // The room around the rows rides on the rows, so the list's extent
        // covers it and its end is the end of the last row.
        let gutter = self.gutter;
        let list = bottom_anchored::bottom_anchored_list(
            self.state.clone(),
            self.estimate,
            self.lasts,
            gutter,
            self.beside,
            move |index, window, cx| {
                div()
                    .w_full()
                    .when(index == 0, |this| this.pt_2())
                    .when(index + 1 == item_count, |this| this.pb_2())
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .px(gutter)
                            .child(renderer(index, window, cx)),
                    )
                    .into_any_element()
            },
        );
        let tokens = cx.theme().semantic_tokens();
        div()
            .id(id.clone())
            .relative()
            .size_full()
            .min_h_0()
            .overflow_hidden()
            .child(
                div()
                    .id((id.clone(), "viewport"))
                    .role(Role::Log)
                    .size_full()
                    .min_h_0()
                    .min_w_0()
                    .child(list)
                    .child(scrollbar_strip(&scrollbar)),
            )
            .when(jump_visibility > 0., |this| {
                let state = self.state.clone();
                this.child(
                    div()
                        .absolute()
                        .left_0()
                        .right(self.beside)
                        .bottom(rems(0.5 + jump_visibility * 0.5))
                        .flex()
                        .justify_center()
                        .opacity(jump_visibility)
                        .child(
                            Button::new((id, "jump-to-latest"))
                                .secondary()
                                .icon(IconName::ArrowDown)
                                .tooltip(self.jump_button_label)
                                .rounded(cx.theme().radius_full())
                                .border_1()
                                .border_color(tokens.colors.border)
                                .bg(tokens.colors.background)
                                .text_color(tokens.colors.foreground)
                                .on_click(move |_, _, cx| {
                                    state.update(cx, |state, cx| state.scroll_to_end(cx));
                                })
                                .when(!scrolled_up, |button| button.disabled(true)),
                        ),
                )
            })
            .refine_style(&self.style)
    }
}

/// The kit's scrollbar in a strip of its own at the list's right edge.
///
/// The kit's scrollbar takes the pointer over all of the place it is laid out
/// in, not only over its track. A web view in a row, which the window draws
/// beneath its own content, gets no press, drag or wheel under it, so the
/// kit's `vertical_scrollbar`, laid out over the whole list, left the pages
/// agents show dead to the pointer (#1399).
fn scrollbar_strip(scrollbar: &ScrollbarMoves) -> impl IntoElement {
    div()
        .absolute()
        .top_0()
        .right_0()
        .bottom_0()
        .w(Scrollbar::width())
        .debug_selector(|| "scrollbar-strip".into())
        .child(Scrollbar::vertical(scrollbar).viewport_from_layout())
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    // Named, not globbed: a glob brings in the kit's `test` macro in place
    // of the built-in one its expansion uses.
    use gpui_kit::{
        AppContext as _, Context, Entity, IntoElement, ParentElement as _, Pixels, Render,
        Styled as _, TestAppContext, VisualTestContext, Window, canvas, div, px, size,
    };

    use gpui_kit::component::scroll::ScrollbarHandle as _;
    use gpui_kit::point;

    use super::{HeightAt, ScrollbarMoves, Scroller, ScrollerState, reading_row};

    #[test]
    fn the_row_read_is_the_first_past_the_line_below_the_top() {
        // Rows 100 high from y 0, the line at 25 and the screen to 400.
        let bottom = |row: usize| Some(px(row as f32 * 100. + 100.));
        assert_eq!(reading_row(0, 10, px(25.), px(400.), bottom), Some(0));
        // Scrolled 90 down: the first row shows its last 10px, above the line.
        assert_eq!(reading_row(0, 10, px(115.), px(490.), bottom), Some(1));
        // A row that ends right on the line is left behind.
        assert_eq!(reading_row(0, 10, px(100.), px(475.), bottom), Some(1));
    }

    #[test]
    fn the_end_on_screen_reads_the_last_row() {
        let bottom = |row: usize| Some(px(row as f32 * 100. + 100.));
        // The last row ends at 1000: on screen at the end, and a pixel short.
        assert_eq!(reading_row(6, 10, px(625.), px(1000.), bottom), Some(9));
        assert_eq!(reading_row(6, 10, px(624.), px(999.), bottom), Some(9));
        // Further up, the row at the line is read.
        assert_eq!(reading_row(6, 10, px(620.), px(995.), bottom), Some(6));
        // A list shorter than the screen is all on screen, so at its end.
        assert_eq!(reading_row(0, 2, px(25.), px(400.), bottom), Some(1));
    }

    #[test]
    fn rows_not_measured_leave_the_row_read_unknown() {
        let unmeasured = |row: usize| (row != 1).then(|| px(row as f32 * 100. + 100.));
        assert_eq!(reading_row(0, 10, px(125.), px(500.), unmeasured), None);
        // Past the row read, a row not measured does not matter.
        assert_eq!(reading_row(0, 10, px(25.), px(400.), unmeasured), Some(0));
        // Scrolled to the end before laying out, the top is past the rows.
        let bottom = |row: usize| Some(px(row as f32 * 100. + 100.));
        assert_eq!(reading_row(10, 10, px(25.), px(400.), bottom), None);
        assert_eq!(reading_row(0, 0, px(25.), px(400.), bottom), None);
    }

    /// Rows in a 400px window, with a multi-screen reply at index 90.
    struct Rows {
        state: Entity<ScrollerState>,
        height: Pixels,
        reply: Pixels,
        beside: Pixels,
        hint: Option<Pixels>,
        painted_bottoms: Rc<RefCell<Vec<(usize, Pixels)>>>,
        rendered: Rc<RefCell<Vec<usize>>>,
    }

    impl Render for Rows {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let height = self.height;
            let reply = self.reply;
            let painted_bottoms = self.painted_bottoms.clone();
            let rendered = self.rendered.clone();
            let list = Scroller::new("rows", self.state.clone(), move |index, _, _| {
                rendered.borrow_mut().push(index);
                let painted_bottoms = painted_bottoms.clone();
                div()
                    .h(if index == 90 { reply } else { height })
                    .w_full()
                    .child(
                        canvas(
                            |bounds, _, _| bounds.bottom(),
                            move |_, bottom, _, _| {
                                painted_bottoms.borrow_mut().push((index, bottom));
                            },
                        )
                        .size_full(),
                    )
            });
            let list = match self.hint {
                Some(hint) => list.estimate_heights(move |index| {
                    Box::new(move |_| if index == 90 { hint } else { height })
                }),
                None => list,
            };
            div()
                .size_full()
                .child(list.room_beside(self.beside).size_full())
        }
    }

    fn list(count: usize, cx: &mut TestAppContext) -> (Entity<Rows>, &mut VisualTestContext) {
        cx.update(gpui_kit::component::init);
        let (rows, cx) = cx.add_window_view(|_, cx| Rows {
            state: cx.new(|cx| ScrollerState::new(count, cx)),
            height: px(100.),
            reply: px(1800.),
            beside: px(0.),
            hint: None,
            painted_bottoms: Rc::default(),
            rendered: Rc::default(),
        });
        cx.simulate_resize(size(px(600.), px(400.)));
        cx.run_until_parked();
        (rows, cx)
    }

    fn reading(rows: &Entity<Rows>, cx: &mut VisualTestContext) -> Option<usize> {
        rows.read_with(cx, |rows, cx| rows.state.read(cx).reading_row())
    }

    fn state(rows: &Entity<Rows>, cx: &mut VisualTestContext) -> Entity<ScrollerState> {
        rows.read_with(cx, |rows, _| rows.state.clone())
    }

    // #1557: 100 rows of 100px except for the 1800px reply at index 90,
    // just past the 400px overdraw. The first and last rows have 8px padding.
    fn reading_pixel(handle: &ScrollbarMoves) -> Pixels {
        let top = handle.list.logical_scroll_top();
        px(100. * top.item_ix as f32)
            + if top.item_ix > 90 { px(1700.) } else { px(0.) }
            + if top.item_ix > 0 { px(8.) } else { px(0.) }
            + top.offset_in_item
    }

    // gpui-kit's vertical thumb, with its 48px minimum and 4px inset: where
    // its top is, the pixels of rows a pixel of it stands for, and its length.
    fn thumb(handle: &ScrollbarMoves) -> (Pixels, Pixels, Pixels) {
        let height = handle.viewport_bounds().size.height;
        let content = handle.content_size().height;
        let length = (height * (height / content)).max(px(48.));
        let scale = (content - height) / (height - length);
        (
            px(4.) - handle.offset().y / scale,
            px(scale),
            length - px(8.),
        )
    }

    #[gpui_kit::test]
    fn wheeling_up_past_a_long_reply_keeps_the_thumb_moving_up(cx: &mut TestAppContext) {
        let (rows, cx) = list(100, cx);
        let handle = state(&rows, cx).read_with(cx, |state, _| ScrollbarMoves::of(state));
        assert_eq!(reading_pixel(&handle), px(11316.));
        let mut previous = thumb(&handle).0;
        for step in 1..=2 {
            cx.simulate_event(gpui_kit::ScrollEvent {
                position: point(px(300.), px(200.)),
                delta: gpui_kit::ScrollDelta::Pixels(point(px(0.), px(60.))),
                modifiers: Default::default(),
                touch_phase: gpui_kit::TouchPhase::Moved,
                source: gpui_kit::ScrollSource::Pointer,
            });
            cx.run_until_parked();
            let current = thumb(&handle).0;
            assert_eq!(reading_pixel(&handle), px(11316. - 60. * step as f32));
            assert!(current < previous, "{previous:?} -> {current:?}");
            previous = current;
        }
    }

    /// A trackpad's scroll over the rows, up when `distance` is positive.
    fn wheel(distance: f32) -> gpui_kit::PlatformInput {
        gpui_kit::PlatformInput::Scroll(gpui_kit::ScrollEvent {
            position: point(px(300.), px(200.)),
            delta: gpui_kit::ScrollDelta::Pixels(point(px(0.), px(distance))),
            ..Default::default()
        })
    }

    // Counting a wheel again must not cost a frame any more rows.
    #[gpui_kit::test]
    fn an_ordinary_scroll_renders_the_rows_in_view_once(cx: &mut TestAppContext) {
        let (rows, cx) = list(80, cx);
        let state = state(&rows, cx);
        let rendered = rows.read_with(cx, |rows, _| rows.rendered.clone());
        for (start, distance) in [(60, 30.), (10, -30.)] {
            state.update(cx, |state, cx| state.scroll_to_item(start, cx));
            cx.run_until_parked();
            for _ in 0..40 {
                rendered.borrow_mut().clear();
                cx.update(|window, cx| window.dispatch_event(wheel(distance), cx));
                cx.run_until_parked();
                let top = state.read_with(cx, |state, _| state.logical_scroll_top().item_ix);
                let mut rows = rendered.take();
                rows.sort();
                // The 400px in view, and the row the overdraw reached.
                let ahead = rows.iter().filter(|row| !(top..=top + 4).contains(row));
                assert!(ahead.count() <= 1, "{rows:?} from {top}");
                let count = rows.len();
                rows.dedup();
                assert_eq!(rows.len(), count, "each once");
            }
        }
    }

    // Find brings a match into view while a flick's last events still come.
    #[gpui_kit::test]
    fn a_wheel_does_not_keep_a_row_from_its_place_below_the_top(cx: &mut TestAppContext) {
        for landed in [0, 20] {
            for distance in [60., -60.] {
                let (rows, cx) = list(80, cx);
                let state = state(&rows, cx);
                rows.update(cx, |rows, _| rows.height = px(700.));
                cx.update(|window, cx| {
                    state.update(cx, |state, cx| {
                        state.scroll_to_item_below(40, px(96.), cx);
                        state.splice(0..0, landed, cx);
                    });
                    window.dispatch_event(wheel(distance), cx);
                });
                cx.run_until_parked();
                rows.update(cx, |_, cx| cx.notify());
                cx.run_until_parked();
                state.read_with(cx, |state, _| {
                    assert!(!state.is_positioning());
                    let place = state.item_bounds(40 + landed).unwrap().top();
                    assert_eq!(place - state.viewport().top(), px(96.), "{distance}");
                });
            }
        }
    }

    // Input that comes after rows changed and before the list is laid out.
    #[gpui_kit::test]
    fn a_scroll_after_rows_changed_goes_on_from_the_readers_row(cx: &mut TestAppContext) {
        // The reader is 70px into the row at 30, out of 60.
        for (changed, count, row) in [
            // An older page, a turn that opens and one that folds above the
            // reader, and a rewind below.
            (0..0, 20, 50),
            (10..11, 5, 34),
            (5..12, 1, 24),
            (40..60, 0, 30),
        ] {
            for input in ["wheel", "trackpad over the rail", "scrollbar"] {
                let (rows, cx) = list(60, cx);
                let state = state(&rows, cx);
                let handle = state.read_with(cx, |state, _| ScrollbarMoves::of(state));
                state.update(cx, |state, cx| {
                    state.scroll_to_item(30, cx);
                    state.scroll_by(px(70.), cx);
                });
                cx.run_until_parked();
                if input == "scrollbar" {
                    handle.start_drag();
                }
                let top = cx.update(|window, cx| {
                    state.update(cx, |state, cx| state.splice(changed.clone(), count, cx));
                    for _ in 0..2 {
                        match input {
                            "wheel" => {
                                window.dispatch_event(wheel(20.), cx);
                            }
                            "scrollbar" => {
                                handle.set_offset(handle.offset() + point(px(0.), px(20.)))
                            }
                            _ => state.update(cx, |state, cx| state.scroll_by(px(-20.), cx)),
                        }
                    }
                    rows.update(cx, |_, cx| cx.notify());
                    state.read(cx).logical_scroll_top().item_ix
                });
                assert_eq!(top, row, "{input}, {changed:?} to {count}");
                cx.run_until_parked();
                let top = handle.list.logical_scroll_top();
                // The thumb's travel stands for more or less of the rows.
                let near = if input == "scrollbar" { px(8.) } else { px(0.) };
                assert_eq!(top.item_ix, row, "{input}, {changed:?} to {count}");
                assert!(
                    (top.offset_in_item - px(30.)).abs() <= near,
                    "{input}: {top:?}"
                );
            }
        }
    }

    #[gpui_kit::test]
    fn a_drag_stays_at_the_end_when_the_rows_there_go_away(cx: &mut TestAppContext) {
        let (rows, cx) = list(60, cx);
        let state = state(&rows, cx);
        let handle = state.read_with(cx, |state, _| ScrollbarMoves::of(state));
        state.update(cx, |state, cx| state.scroll_to_item(40, cx));
        cx.run_until_parked();
        handle.start_drag();
        state.update(cx, |state, cx| {
            state.splice(30..60, 0, cx);
            handle.set_offset(handle.offset() + point(px(0.), px(20.)));
        });
        cx.run_until_parked();
        let top = handle.list.logical_scroll_top();
        assert!((25..=26).contains(&top.item_ix), "{top:?}");
    }

    // The rows a hitch crosses were not laid out, and are taller than the list
    // takes such rows to be.
    #[gpui_kit::test]
    fn a_long_scroll_in_one_frame_counts_the_rows_it_crosses(cx: &mut TestAppContext) {
        for landed in [false, true] {
            let (rows, cx) = list(40, cx);
            let state = state(&rows, cx);
            rows.update(cx, |rows, cx| {
                rows.height = px(300.);
                cx.notify();
            });
            state.update(cx, |state, cx| {
                state.remeasure(cx);
                state.scroll_to_item(if landed { 2 } else { 20 }, cx);
            });
            cx.run_until_parked();
            let read = |state: &ScrollerState| {
                let top = state.logical_scroll_top();
                px(300. * top.item_ix as f32) + top.offset_in_item
            };
            let before = state.read_with(cx, |state, _| read(state));
            state.update(cx, |state, cx| {
                if landed {
                    state.splice(0..0, 20, cx);
                }
                for _ in 0..50 {
                    state.scroll_by(px(-40.), cx);
                }
            });
            cx.run_until_parked();
            let after = state.read_with(cx, |state, _| read(state));
            let added = if landed { px(6000.) } else { px(0.) };
            assert_eq!(after - added, before - px(2000.));
            // The row at the top grows as its Markdown finishes parsing, and
            // what shows of it stays.
            let top = state.read_with(cx, |state, _| state.logical_scroll_top());
            rows.update(cx, |rows, cx| {
                rows.height = px(350.);
                cx.notify();
            });
            cx.run_until_parked();
            let grown = state.read_with(cx, |state, _| state.logical_scroll_top());
            assert_eq!(grown.item_ix, top.item_ix);
            assert_eq!(grown.offset_in_item, top.offset_in_item + px(50.));
        }
    }

    fn check_drag(distance: f32, cx: &mut TestAppContext) {
        let (rows, cx) = list(100, cx);
        let scroller = state(&rows, cx);
        let handle = scroller.read_with(cx, |state, _| ScrollbarMoves::of(state));
        let start = handle.offset().y;
        let scale = thumb(&handle).1;
        let draw = |cx: &mut VisualTestContext| {
            rows.update(cx, |_, cx| cx.notify());
            cx.run_until_parked();
            reading_pixel(&handle)
        };
        let drag = |distance: f32| handle.set_offset(point(px(0.), start + scale * distance));
        handle.start_drag();
        drag(distance);
        let first = draw(cx);
        assert!(first < px(11316.));
        assert_eq!(draw(cx), first);
        drag(distance + 1.);
        let next = draw(cx);
        drag(distance + 1.);
        handle.end_drag();
        let released = draw(cx);
        assert!((handle.offset().y - start - scale * (distance + 1.)).abs() < px(0.01));
        assert!(next < first && first - next <= scale * 2.);
        assert_eq!(released, next);
    }

    #[gpui_kit::test]
    fn one_more_pixel_and_release_after_a_long_drag(cx: &mut TestAppContext) {
        check_drag(55., cx);
    }

    #[gpui_kit::test]
    fn one_more_pixel_as_the_reply_enters_overdraw(cx: &mut TestAppContext) {
        check_drag(5., cx);
    }

    #[gpui_kit::test]
    fn a_fast_drag_and_small_steps_reach_the_same_line_in_a_long_reply(cx: &mut TestAppContext) {
        let mut arrivals = Vec::new();
        for stride in [1, 11, 55] {
            let (rows, cx) = list(100, cx);
            let handle = state(&rows, cx).read_with(cx, |state, _| ScrollbarMoves::of(state));
            let start = handle.offset().y;
            let scale = thumb(&handle).1;
            let mut previous = reading_pixel(&handle);
            handle.start_drag();
            for step in (stride..=110).step_by(stride) {
                handle.set_offset(point(px(0.), start + scale * step as f32));
                rows.update(cx, |_, cx| cx.notify());
                cx.run_until_parked();
                let current = reading_pixel(&handle);
                assert!(current < previous && previous - current < scale * (2 * stride) as f32);
                if step == 55 {
                    assert_eq!(handle.list.logical_scroll_top().item_ix, 90);
                    arrivals.push(current);
                }
                previous = current;
            }
            assert!(handle.list.logical_scroll_top().item_ix < 90);
            handle.end_drag();
            rows.update(cx, |_, cx| cx.notify());
            cx.run_until_parked();
            assert_eq!(previous, reading_pixel(&handle));
        }
        assert_eq!(arrivals, [arrivals[0]; 3]);
    }

    #[gpui_kit::test]
    fn a_distant_reply_has_one_destination_even_if_it_finishes_parsing(cx: &mut TestAppContext) {
        let mut arrivals = Vec::new();
        for stride in [1, 10, 140] {
            let (rows, cx) = list(150, cx);
            rows.update(cx, |rows, _| {
                rows.hint = Some(px(1500.));
                // On a direct seek the fenced code block is still parsing.
                if stride == 140 {
                    rows.reply = px(1795.);
                }
            });
            let handle = state(&rows, cx).read_with(cx, |state, _| ScrollbarMoves::of(state));
            let start = handle.offset().y;
            let scale = thumb(&handle).1;
            let draw = |cx: &mut VisualTestContext| {
                rows.update(cx, |_, cx| cx.notify());
                cx.run_until_parked();
                reading_pixel(&handle)
            };
            let drag = |step| handle.set_offset(point(px(0.), start + scale * step as f32));
            let mut previous = reading_pixel(&handle);
            handle.start_drag();
            for step in (stride..=140).step_by(stride) {
                drag(step);
                let current = draw(cx);
                assert!(current < previous && previous - current < scale * (2 * stride) as f32);
                previous = current;
            }
            assert_eq!(handle.list.logical_scroll_top().item_ix, 90);
            rows.update(cx, |rows, _| rows.reply = px(1800.));
            let arrival = draw(cx);
            assert!((arrival - previous).abs() <= px(5.));
            assert_eq!(draw(cx), arrival);
            arrivals.push(arrival);
            drag(175);
            assert!(draw(cx) < arrival);
            assert!(handle.list.logical_scroll_top().item_ix < 90);
            drag(140);
            assert_eq!(draw(cx), arrival);
            handle.end_drag();
            assert_eq!(draw(cx), arrival);
        }
        assert_eq!(arrivals, [arrivals[0]; 3]);
    }

    #[gpui_kit::test]
    fn a_long_seek_only_measures_the_anchor_and_destination(cx: &mut TestAppContext) {
        use super::{drag::Drag, scrollbar::Range};
        let (rows, cx) = list(2000, cx);
        let handle = state(&rows, cx).read_with(cx, |state, _| ScrollbarMoves::of(state));
        let mut measured = Vec::new();
        let mut height = |index| {
            measured.push(index);
            px(100.)
        };
        let thumb = Range {
            top: px(500.),
            max: px(500.),
        };
        let (width, estimate) = (px(600.), |_| Box::new(|_| px(100.)) as HeightAt);
        let drag = Drag::new(&handle.list, thumb, 0, width, Some(&estimate), &mut height);
        drag.seek(&handle.list, px(50.), 0, px(8.), &mut height);
        assert_eq!(measured.len(), 2);
        assert!(measured[0] > 1900 && measured[1] < 210);
    }

    #[gpui_kit::test]
    fn an_older_page_does_not_accelerate_the_rest_of_a_drag(cx: &mut TestAppContext) {
        let (rows, cx) = list(50, cx);
        let scroller = state(&rows, cx);
        let handle = scroller.read_with(cx, |state, _| ScrollbarMoves::of(state));
        let scale = thumb(&handle).1;
        let draw = |cx: &mut VisualTestContext| {
            rows.update(cx, |_, cx| cx.notify());
            cx.run_until_parked();
        };
        handle.start_drag();
        handle.set_offset(point(px(0.), -scale * 10.));
        draw(cx);
        let before = handle.list.bounds_for_item(2).unwrap().top();
        scroller.update(cx, |state, cx| state.splice(0..0, 20, cx));
        draw(cx);
        let mut last = handle.list.bounds_for_item(22).unwrap().top();
        assert_eq!(last, before);
        for step in (0..10).rev() {
            handle.set_offset(point(px(0.), -scale * step as f32));
            draw(cx);
            let top = handle.list.bounds_for_item(22).unwrap().top();
            assert!(top > last && top - last < scale * 2.);
            last = top;
        }
        handle.end_drag();
        draw(cx);
        assert_eq!(handle.list.bounds_for_item(20).unwrap().top(), px(8.));
        assert_eq!(handle.list.bounds_for_item(22).unwrap().top(), last);
    }

    #[gpui_kit::test]
    fn a_drag_keeps_the_line_on_prepend_and_follows_at_the_bottom(cx: &mut TestAppContext) {
        let (rows, cx) = list(50, cx);
        let scroller = state(&rows, cx);
        let handle = scroller.read_with(cx, |state, _| ScrollbarMoves::of(state));
        let draw = |cx: &mut VisualTestContext| {
            rows.update(cx, |_, cx| cx.notify());
            cx.run_until_parked();
        };

        handle.start_drag();
        handle.set_offset(point(px(0.), px(0.)));
        draw(cx);
        assert_eq!(handle.list.logical_scroll_top().item_ix, 0);
        let first_text = handle.list.bounds_for_item(0).unwrap().top() + px(8.);
        scroller.update(cx, |state, cx| state.splice(0..0, 20, cx));
        draw(cx);
        handle.set_offset(point(px(0.), px(0.)));
        draw(cx);
        assert_eq!(handle.list.bounds_for_item(20).unwrap().top(), first_text);
        handle.set_offset(point(px(0.), px(400.) - handle.content_size().height));
        handle.end_drag();
        draw(cx);
        assert!(handle.list.is_following_tail());
        scroller.update(cx, |state, cx| state.splice(70..70, 1, cx));
        draw(cx);
        assert_eq!(handle.list.bounds_for_item(70).unwrap().bottom(), px(400.));
    }

    #[gpui_kit::test]
    fn a_page_prefetched_by_the_wheel_does_not_reverse_the_thumb(cx: &mut TestAppContext) {
        let (rows, cx) = list(15, cx);
        let state = state(&rows, cx);
        let handle = state.read_with(cx, |state, _| ScrollbarMoves::of(state));
        let draw = |cx: &mut VisualTestContext| {
            rows.update(cx, |_, cx| cx.notify());
            cx.run_until_parked();
            thumb(&handle).0
        };
        state.update(cx, |state, cx| state.scroll_by(px(-400.), cx));
        let before = draw(cx);
        assert!(state.read_with(cx, |state, _| state.take_older_request()));
        state.update(cx, |state, cx| state.splice(0..0, 40, cx));
        assert_eq!(draw(cx), before);
        state.update(cx, |state, cx| state.scroll_by(px(-60.), cx));
        assert!(draw(cx) < before);
    }

    #[gpui_kit::test]
    fn a_page_the_wheel_brings_shortens_the_thumb_from_below(cx: &mut TestAppContext) {
        // Ten questions and their answers, then the rest of eighty. Rows are
        // higher and lower than the 100px they count as before they are laid
        // out. The last page of the low ones has fewer pixels than the pages
        // before it turned out to lack.
        for (height, first_page) in [(px(190.), 20), (px(60.), 5)] {
            let (rows, cx) = list(20, cx);
            rows.update(cx, |rows, _| (rows.height, rows.reply) = (height, height));
            cx.simulate_resize(size(px(600.), px(900.)));
            let state = state(&rows, cx);
            let handle = state.read_with(cx, |state, _| ScrollbarMoves::of(state));
            let draw = |cx: &mut VisualTestContext| {
                rows.update(cx, |_, cx| cx.notify());
                cx.run_until_parked();
                let (top, _, length) = thumb(&handle);
                (top, length)
            };
            let mut last = draw(cx);
            let mut pages = vec![first_page, 40, 40, 40];
            while !pages.is_empty() || handle.list.logical_scroll_top().item_ix > 0 {
                cx.update(|window, cx| window.dispatch_event(wheel(30.), cx));
                let now = draw(cx);
                assert!(now.0 <= last.0 && now.1 <= last.1, "{last:?} to {now:?}");
                last = now;
                if state.read_with(cx, |state, _| state.take_older_request())
                    && let Some(count) = pages.pop()
                {
                    state.update(cx, |state, cx| state.splice(0..0, count, cx));
                    let now = draw(cx);
                    assert!((now.0 - last.0).abs() < px(0.01), "{last:?} to {now:?}");
                    let shorter = now.1 < last.1 || now.1 == px(40.);
                    let as_long = pages.is_empty() && now.1 == last.1;
                    assert!(shorter || as_long, "{last:?} to {now:?}");
                    last = now;
                }
            }
        }
    }

    #[gpui_kit::test]
    fn a_page_shortens_the_thumb_only_once_a_drag_ends(cx: &mut TestAppContext) {
        for before_the_press in [false, true] {
            let (rows, cx) = list(10, cx);
            let state = state(&rows, cx);
            let handle = state.read_with(cx, |state, _| ScrollbarMoves::of(state));
            let draw = |cx: &mut VisualTestContext| {
                rows.update(cx, |_, cx| cx.notify());
                cx.run_until_parked();
                thumb(&handle).2
            };
            state.update(cx, |state, cx| state.scroll_by(px(-300.), cx));
            let long = draw(cx);
            if !before_the_press {
                handle.start_drag();
            }
            state.update(cx, |state, cx| {
                state.splice(0..0, 20, cx);
                if before_the_press {
                    handle.start_drag();
                }
            });
            assert_eq!(draw(cx), long);
            handle.set_offset(handle.offset() + point(px(0.), px(20.)));
            assert_eq!(draw(cx), long);
            handle.end_drag();
            assert!(draw(cx) < long);
            let loaded = px(400.) + handle.list.max_offset_for_scrollbar().y;
            assert_eq!(handle.content_size().height, loaded);
        }
    }

    #[gpui_kit::test]
    fn the_wheel_looks_ahead_by_viewport_height(cx: &mut TestAppContext) {
        let (rows, cx) = list(50, cx);
        let state = state(&rows, cx);
        state.update(cx, |s, cx| {
            s.scroll_to_item(12, cx);
            s.scroll_by(px(-60.), cx);
            assert!(!s.take_older_request());
            s.scroll_by(px(-500.), cx);
            assert!(s.logical_scroll_top().item_ix > 3);
            assert!(s.take_older_request());
            // It goes on calling for pages until enough is above the reader.
            assert!(s.take_older_request());
            s.scroll_to_item(30, cx);
            assert!(!s.take_older_request());
            s.scroll_to_item(3, cx);
            assert!(!s.take_older_request());
        });
    }

    #[gpui_kit::test]
    fn holding_the_top_advances_but_releasing_pins_a_late_page(cx: &mut TestAppContext) {
        use std::time::Duration;
        let (rows, cx) = list(50, cx);
        let state = state(&rows, cx);
        let handle = state.read_with(cx, |state, _| ScrollbarMoves::of(state));
        let draw = |cx: &mut VisualTestContext| {
            rows.update(cx, |_, cx| cx.notify());
            cx.run_until_parked();
        };
        handle.start_drag();
        handle.set_offset(point(px(0.), px(0.)));
        draw(cx);
        assert!(state.read_with(cx, |state, _| state.take_older_request()));
        state.update(cx, |state, cx| state.splice(0..0, 20, cx));
        draw(cx);
        assert_eq!(handle.list.bounds_for_item(20).unwrap().top(), px(8.));
        assert!(!state.read_with(cx, |state, _| state.take_older_request()));
        cx.executor().advance_clock(Duration::from_millis(450));
        draw(cx);
        assert_eq!(handle.list.logical_scroll_top().item_ix, 0);
        assert!(state.read_with(cx, |state, _| state.take_older_request()));
        handle.end_drag();
        draw(cx);
        state.update(cx, |state, cx| state.splice(0..0, 20, cx));
        draw(cx);
        // The predecessor at index 19 grows once its Markdown is ready.
        rows.update(cx, |rows, _| rows.height = px(500.));
        cx.executor().advance_clock(Duration::from_secs(1));
        draw(cx);
        assert_eq!(handle.list.bounds_for_item(20).unwrap().top(), px(8.));
        assert!(!state.read_with(cx, |state, _| state.take_older_request()));
    }

    #[gpui_kit::test]
    fn cancelling_a_hold_ignores_the_kits_final_pointer_event(cx: &mut TestAppContext) {
        let (rows, cx) = list(50, cx);
        let state = state(&rows, cx);
        let handle = state.read_with(cx, |state, _| ScrollbarMoves::of(state));
        let draw = |cx: &mut VisualTestContext| {
            rows.update(cx, |_, cx| cx.notify());
            cx.run_until_parked();
        };
        handle.start_drag();
        handle.set_offset(point(px(0.), px(0.)));
        draw(cx);
        state.update(cx, |state, cx| state.splice(0..0, 20, cx));
        draw(cx);
        state.read_with(cx, |state, _| state.cancel_drag());
        draw(cx);
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(1));
        handle.set_offset(point(px(0.), px(0.)));
        handle.end_drag();
        draw(cx);
        assert_eq!(handle.list.bounds_for_item(20).unwrap().top(), px(8.));
        assert!(!state.read_with(cx, |state, _| state.take_older_request()));
    }

    #[gpui_kit::test]
    fn a_list_shows_its_newest_rows(cx: &mut TestAppContext) {
        let (rows, cx) = list(50, cx);
        assert_eq!(reading(&rows, cx), Some(49));
    }

    #[gpui_kit::test]
    fn the_scrollbar_takes_the_pointer_only_at_the_edge_of_the_list(cx: &mut TestAppContext) {
        let (_, cx) = list(50, cx);
        let strip = cx.debug_bounds("scrollbar-strip").unwrap();
        assert_eq!(strip.size, size(px(16.), px(400.)));
        assert_eq!(strip.right(), px(600.));
        // The kit's own place for it, which is over the whole list.
        assert!(cx.debug_bounds("scrollbar-overlay").is_none());
    }

    #[gpui_kit::test]
    fn room_beside_the_rows_moves_neither_the_scrollbar_nor_the_reader(cx: &mut TestAppContext) {
        let (rows, cx) = list(50, cx);
        let scroller = state(&rows, cx);
        let strip = cx.debug_bounds("scrollbar-strip").unwrap();
        scroller.update(cx, |state, cx| {
            state.scroll_to_item(20, cx);
            state.scroll_by(px(30.), cx);
        });
        for beside in [px(200.), px(0.)] {
            rows.update(cx, |rows, cx| {
                rows.beside = beside;
                cx.notify();
            });
            cx.run_until_parked();
            assert_eq!(cx.debug_bounds("scrollbar-strip"), Some(strip));
            scroller.read_with(cx, |state, _| {
                assert_eq!(state.row_width(), px(600. - 24.) - beside);
                let row = state.item_bounds(20).unwrap();
                assert_eq!((row.top(), row.size.width), (px(-30.), px(600.) - beside));
            });
        }
    }

    #[gpui_kit::test]
    fn rows_that_shrink_anchor_at_the_bottom(cx: &mut TestAppContext) {
        let (rows, cx) = list(2, cx);
        let scroller = state(&rows, cx);
        let set_height = |height, cx: &mut VisualTestContext| {
            rows.update(cx, |rows, cx| {
                rows.height = px(height);
                scroller.update(cx, |state, cx| {
                    state.remeasure_items(0..2, cx);
                });
                cx.notify();
            });
            cx.run_until_parked();
        };
        set_height(250., cx);
        assert_eq!(
            scroller.read_with(cx, |state, _| state.viewport().top()),
            px(0.)
        );
        set_height(100., cx);
        assert_eq!(
            scroller.read_with(cx, |state, _| state.viewport().top()),
            px(184.)
        );
    }

    #[gpui_kit::test]
    fn rows_that_fall_short_fill_one_row_at_a_time_at_the_newest(cx: &mut TestAppContext) {
        let (rows, cx) = list(1, cx);
        let scroller = state(&rows, cx);
        assert!(scroller.read_with(cx, |state, _| state.falls_short()));
        // An observer adds an older row above the rest each time the rows
        // fall short, as the thread view asks for an older page.
        let asked = Rc::new(RefCell::new(0));
        let _filling = cx.update({
            let asked = asked.clone();
            |_, cx| {
                cx.observe(&scroller, move |scroller, cx| {
                    if scroller.read(cx).falls_short() {
                        *asked.borrow_mut() += 1;
                        scroller.update(cx, |state, cx| {
                            state.splice(0..0, 1, cx);
                        });
                    }
                })
            }
        });
        scroller.update(cx, |state, cx| state.remeasure(cx));
        cx.run_until_parked();
        // Rows 100 high with 8px above and below fill 400 at four, and each
        // row is laid out before the next is asked for.
        assert_eq!(*asked.borrow(), 3);
        assert_eq!(scroller.read_with(cx, |state, _| state.item_count()), 4);
        assert!(!scroller.read_with(cx, |state, _| state.falls_short()));
        // The newest row stays at the bottom while the rows arrive.
        assert_eq!(reading(&rows, cx), Some(3));
        assert!(scroller.read_with(cx, |state, _| state.is_following_tail()));
        assert_eq!(
            scroller.read_with(cx, |state, _| state.item_bounds(3).unwrap().bottom()),
            px(400.)
        );
        // A taller window leaves room again and asks for one more.
        cx.simulate_resize(size(px(600.), px(500.)));
        cx.run_until_parked();
        assert_eq!(*asked.borrow(), 4);
        assert_eq!(scroller.read_with(cx, |state, _| state.item_count()), 5);
    }

    #[gpui_kit::test]
    fn a_scrollbar_drag_tells_the_observers_as_a_wheel_scroll_does(cx: &mut TestAppContext) {
        let (rows, cx) = list(50, cx);
        let scroller = state(&rows, cx);
        let heard = Rc::new(RefCell::new(0));
        let _listening = cx.update({
            let heard = heard.clone();
            |_, cx| cx.observe(&scroller, move |_, _| *heard.borrow_mut() += 1)
        });
        // The reader drags the thumb to the top of the track, and the
        // scrollbar draws the view it is in again, as the kit's does.
        let handle = scroller.read_with(cx, |state, _| ScrollbarMoves::of(state));
        handle.start_drag();
        handle.set_offset(point(px(0.), px(0.)));
        handle.end_drag();
        rows.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        // The top of the track reaches the first loaded row.
        assert!(reading(&rows, cx) < Some(49));
        // The thread view hears of it, to load the page above.
        assert_eq!(*heard.borrow(), 1);
        // Drawn again with no drag, nothing more is heard.
        rows.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        assert_eq!(*heard.borrow(), 1);
    }

    #[gpui_kit::test]
    fn another_threads_rows_open_at_their_newest_row(cx: &mut TestAppContext) {
        let (rows, cx) = list(50, cx);
        let scroller = state(&rows, cx);
        // The reader goes back to the first rows of a long thread.
        scroller.update(cx, |state, cx| state.scroll_to_item(0, cx));
        cx.run_until_parked();
        assert_eq!(reading(&rows, cx), Some(0));
        // Another thread opens as a thread view opens one: its rows go, the
        // list goes back to following its newest row, and the new rows come.
        let open = |count: usize, cx: &mut VisualTestContext| {
            scroller.update(cx, |state, cx| {
                let old = state.item_count();
                state.splice(0..old, 0, cx);
                state.scroll_to_end(cx);
                state.splice(0..0, count, cx);
            });
            cx.run_until_parked();
        };
        // One longer than the screen opens at its newest row.
        open(8, cx);
        assert_eq!(reading(&rows, cx), Some(7));
        assert!(scroller.read_with(cx, |state, _| state.is_following_tail()));
        // A short thread ends at the bottom on the first frame that paints it.
        let painted_bottoms = rows.read_with(cx, |rows, _| rows.painted_bottoms.clone());
        painted_bottoms.borrow_mut().clear();
        open(2, cx);
        // The row leaves 8px below its content.
        assert_eq!(
            painted_bottoms
                .borrow()
                .iter()
                .find(|(index, _)| *index == 1),
            Some(&(1, px(392.)))
        );
        assert_eq!(reading(&rows, cx), Some(1));
        let last_bottom = |cx: &mut VisualTestContext| {
            scroller.read_with(cx, |state, _| {
                state.item_bounds(state.item_count() - 1).unwrap().bottom()
            })
        };
        assert_eq!(last_bottom(cx), px(400.));

        cx.simulate_resize(size(px(600.), px(150.)));
        cx.run_until_parked();
        assert_eq!(last_bottom(cx), px(150.));
        assert_eq!(
            scroller.read_with(cx, |state, _| state.viewport().top()),
            px(0.)
        );

        cx.simulate_resize(size(px(600.), px(400.)));
        cx.run_until_parked();
        open(1, cx);
        assert_eq!(last_bottom(cx), px(400.));

        open(50, cx);
        assert_eq!(reading(&rows, cx), Some(49));
        scroller.update(cx, |state, cx| state.scroll_to_item(0, cx));
        cx.run_until_parked();
        assert_eq!(reading(&rows, cx), Some(0));
        assert_eq!(
            scroller.read_with(cx, |state, _| state.viewport().top()),
            px(0.)
        );
    }
}
