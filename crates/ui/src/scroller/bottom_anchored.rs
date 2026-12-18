use gpui_kit::*;

use super::ScrollerState;

/// Lays out a short list at the bottom of its slot before its first paint.
/// The list stays top-aligned so its scroll anchors and row bounds agree.
pub(super) fn bottom_anchored_list(
    state: Entity<ScrollerState>,
    mut render_row: impl FnMut(usize, &mut Window, &mut App) -> AnyElement + 'static,
) -> impl IntoElement {
    canvas(
        move |bounds, window, cx| {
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
                        let state = state.clone();
                        cx.defer(move |cx| state.update(cx, |_, cx| cx.notify()));
                    }
                }
            }
            let mut list = list(list_state, move |index, window, cx| {
                measured
                    .get_mut(count - 1 - index)
                    .and_then(Option::take)
                    .unwrap_or_else(|| render_row(index, window, cx))
            })
            .size_full()
            .min_h_0()
            .into_any_element();
            let origin = bounds.origin + point(px(0.), inset);
            let size = size(bounds.size.width, bounds.size.height - inset);
            list.prepaint_as_root(origin, size.into(), window, cx);
            list
        },
        |_, mut list, window, cx| list.paint(window, cx),
    )
    .size_full()
    .min_h_0()
}
