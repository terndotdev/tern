use std::cell::RefCell;
use std::rc::Rc;

use gpui_kit::*;

use super::ahead::{self, Laid, Lasts};
use super::{ScrollbarMoves, ScrollerState, travel};

/// Lays out a short list at the bottom of its slot before its first paint.
/// The list stays top-aligned so its scroll anchors and row bounds agree.
pub(super) fn bottom_anchored_list(
    state: Entity<ScrollerState>,
    estimate: Option<Box<super::RowEstimate>>,
    lasts: Box<Lasts>,
    gutter: Rems,
    beside: Pixels,
    render_row: impl FnMut(usize, &mut Window, &mut App) -> AnyElement + 'static,
) -> impl IntoElement {
    let wheeled = state.clone();
    let (pressed, typed) = (state.clone(), state.clone());
    // The list holds on to one, and rows are drawn after it is laid out too.
    let render_row = Rc::new(RefCell::new(render_row));
    let mut render_row =
        move |index, window: &mut Window, cx: &mut App| render_row.borrow_mut()(index, window, cx);
    canvas(
        move |mut bounds, window, cx| {
            // The rows' own room from here on. The list takes the rest of the
            // width too, as its padding.
            let list_width = bounds.size.width;
            bounds.size.width = (list_width - beside).max(px(0.));
            state.update(cx, |state, _| {
                let gutters = gutter.to_pixels(window.rem_size()) * 2.;
                let width = (bounds.size.width - gutters).max(px(0.));
                // The rows wrap anew. Keep the part of a long one that shows.
                if std::mem::replace(&mut state.row_width, width) != width {
                    state.list_state.remeasure();
                    state.release_end();
                }
            });
            let scroller = state.read(cx);
            let list_state = scroller.list_state.clone();
            let count = list_state.item_count();
            let mut measured = Vec::new();
            let mut inset = px(0.);
            if scroller.overflowing_size != Some(bounds.size) && bounds.size.height > px(0.) {
                let mut height = px(0.);
                let space = size(bounds.size.width.into(), AvailableSpace::MinContent);
                // Start with the newest rows, which the list also needs when
                // following the tail. Measure only layout so hitboxes and
                // accessibility nodes are built once.
                for index in (0..count).rev() {
                    let mut row = render_row(index, window, cx);
                    height += row.layout_as_root(space, window, cx).height;
                    measured.push(Some(row));
                    if height >= bounds.size.height {
                        break;
                    }
                }
                if height >= bounds.size.height {
                    state.update(cx, |state, _| {
                        state.overflowing_size = Some(bounds.size);
                        state.falls_short = false;
                    });
                } else {
                    if count > 0 {
                        inset = bounds.size.height - height;
                    }
                    // Observers hear of rows that leave room once, after the
                    // frame, as they hear of a scroll.
                    let turned = state.update(cx, |state, _| {
                        !std::mem::replace(&mut state.falls_short, true)
                    });
                    if turned {
                        tell_observers(&state, cx);
                    }
                }
            }
            let padding = window.rem_size() * 0.5;
            let mut drawn =
                travel::settle(&state, bounds.size, padding, &mut render_row, window, cx);
            let scrollbar = ScrollbarMoves::of(state.read(cx));
            let mut target = None;
            scrollbar.before_layout(bounds.size, padding, estimate.as_deref(), |index| {
                let space = size(bounds.size.width.into(), AvailableSpace::MinContent);
                let mut row = render_row(index, window, cx);
                let height = row.layout_as_root(space, window, cx).height;
                // The last row sought is also the first one the list draws.
                target = Some((index, row));
                height
            });
            let asked = Rc::new(RefCell::new(Vec::new()));
            let (list_asked, list_row) = (asked.clone(), render_row.clone());
            let mut list = list(list_state, move |index, window, cx| {
                list_asked.borrow_mut().push(index);
                if let Some((_, row)) = target.take_if(|(ix, _)| *ix == index) {
                    return row;
                }
                if let Some(row) = drawn.remove(&index) {
                    return row;
                }
                measured
                    .get_mut(count - 1 - index)
                    .and_then(Option::take)
                    .unwrap_or_else(|| list_row(index, window, cx))
            })
            .size_full()
            .min_h_0()
            .pr(beside)
            .into_any_element();
            let origin = bounds.origin + point(px(0.), inset);
            let size = size(list_width, bounds.size.height - inset);
            list.prepaint_as_root(origin, size.into(), window, cx);
            if scrollbar.after_layout(bounds.size.width, window, cx) {
                tell_observers(&state, cx);
            }
            let laid = Laid {
                bounds: Bounds::new(origin, size),
                row_width: bounds.size.width,
                asked: asked.take(),
            };
            ahead::place(&state, laid, &*lasts, &mut render_row, window, cx);
            list
        },
        move |_, mut list, window, cx| {
            // The last listener added hears an event first, so the list has
            // scrolled by the time it bubbles up to this one.
            let mut from = ListOffset::default();
            window.on_mouse_event(move |event: &ScrollEvent, phase, _, cx| {
                if phase == DispatchPhase::Capture {
                    from = wheeled.read(cx).logical_scroll_top();
                } else {
                    let delta = event.delta.pixel_delta(px(20.)).y;
                    wheeled.update(cx, |state, cx| state.wheel(from, delta, cx));
                }
            });
            window.on_mouse_event(move |_: &MouseDownEvent, phase, _, cx| {
                if phase == DispatchPhase::Capture {
                    pressed.update(cx, |state, _| state.release_end());
                }
            });
            // A click opens a step, and so does Enter on a focused one.
            window.on_key_event(move |_: &KeyDownEvent, phase, _, cx| {
                if phase == DispatchPhase::Capture {
                    typed.update(cx, |state, _| state.release_end());
                }
            });
            list.paint(window, cx);
        },
    )
    .size_full()
    .min_h_0()
}

/// Tells the observers of `state` what a layout found, after the frame.
fn tell_observers(state: &Entity<ScrollerState>, cx: &mut App) {
    let state = state.clone();
    cx.defer(move |cx| state.update(cx, |_, cx| cx.notify()));
}
