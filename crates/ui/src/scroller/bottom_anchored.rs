use gpui_kit::*;

use super::{Prepend, ScrollbarMoves, ScrollerState};

/// Lays out a short list at the bottom of its slot before its first paint.
/// The list stays top-aligned so its scroll anchors and row bounds agree.
pub(super) fn bottom_anchored_list(
    state: Entity<ScrollerState>,
    estimate: Option<Box<super::RowEstimate>>,
    gutter: Rems,
    beside: Pixels,
    mut render_row: impl FnMut(usize, &mut Window, &mut App) -> AnyElement + 'static,
) -> impl IntoElement {
    let wheeled = state.clone();
    canvas(
        move |mut bounds, window, cx| {
            // The rows' own room from here on. The list takes the rest of the
            // width too, as its padding.
            let list_width = bounds.size.width;
            bounds.size.width = (list_width - beside).max(px(0.));
            state.update(cx, |state, _| {
                let gutters = gutter.to_pixels(window.rem_size()) * 2.;
                state.row_width = (bounds.size.width - gutters).max(px(0.));
                // The rows wrap anew. Keep the part of a long one that shows.
                if std::mem::replace(&mut state.beside, beside) != beside {
                    state.list_state.remeasure();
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
            // A wheel can cross rows the list never laid out, whose heights
            // it only guessed. Go as far over their real ones.
            if let Some(travel) = state.update(cx, |state, _| state.travel.take())
                && travel.distance < px(0.)
                && travel.to == list_state.logical_scroll_top()
            {
                let mut top = travel.from;
                top.offset_in_item += travel.distance;
                let lost_padding = state.update(cx, |state, _| {
                    let prepended = &mut state.prepended;
                    prepended
                        .take_if(|it| it.visible.is_none() && it.top == travel.from)
                        .is_some()
                });
                if lost_padding {
                    top.offset_in_item -= padding;
                }
                let mut unseen = None;
                while top.offset_in_item < px(0.) && top.item_ix > 0 {
                    top.item_ix -= 1;
                    let seen = list_state.bounds_for_item(top.item_ix);
                    let height = seen.map_or_else(
                        || {
                            let mut row = render_row(top.item_ix, window, cx);
                            let space = size(bounds.size.width.into(), AvailableSpace::MinContent);
                            row.layout_as_root(space, window, cx).height
                        },
                        |bounds| bounds.size.height,
                    );
                    unseen = seen.is_none().then_some(-top.offset_in_item);
                    top.offset_in_item += height;
                }
                top.offset_in_item = top.offset_in_item.max(px(0.));
                list_state.scroll_to(top);
                // Its Markdown can still be parsing, as a new predecessor's.
                if let Some(visible) = unseen {
                    let visible = Some(visible);
                    state.update(cx, |state, _| {
                        state.prepended = Some(Prepend { top, visible })
                    });
                }
            }
            // The old first row lost its pt_2. If that padding was still
            // visible, put the bottom of its new predecessor in its place.
            // Only do this while the reader is still at that anchor.
            let mut previous = None;
            if let Some(mut anchor) = state.update(cx, |state, _| state.prepended.take())
                && anchor.top == list_state.logical_scroll_top()
                && !list_state.is_following_tail()
            {
                if anchor.visible.is_none() {
                    anchor.top.offset_in_item -= padding;
                    if anchor.top.offset_in_item < px(0.) {
                        anchor.top.item_ix -= 1;
                        anchor.visible = Some(-anchor.top.offset_in_item);
                    }
                }
                if let Some(visible) = anchor.visible {
                    let mut row = render_row(anchor.top.item_ix, window, cx);
                    let space = size(bounds.size.width.into(), AvailableSpace::MinContent);
                    anchor.top.offset_in_item =
                        (row.layout_as_root(space, window, cx).height - visible).max(px(0.));
                    previous = Some((anchor.top.item_ix, row));
                }
                list_state.scroll_to(anchor.top);
                if anchor.visible.is_some() {
                    state.update(cx, |state, _| state.prepended = Some(anchor));
                }
            }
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
            let mut list = list(list_state, move |index, window, cx| {
                if let Some((_, row)) = target.take_if(|(ix, _)| *ix == index) {
                    return row;
                }
                if let Some((_, row)) = previous.take_if(|(ix, _)| *ix == index) {
                    return row;
                }
                measured
                    .get_mut(count - 1 - index)
                    .and_then(Option::take)
                    .unwrap_or_else(|| render_row(index, window, cx))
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
