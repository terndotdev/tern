//! Drawing a view again from what its elements measured as they drew.
//!
//! An element learns its bounds only while the window draws, and GPUI drops
//! a notify sent then: the window marks nothing to draw again, so a view laid
//! out by what it measured kept the old size until something else, such as a
//! move of the pointer, drew the window again. A panel opened or a column
//! resized left the views beside it a frame behind until then. These ask once
//! the frame is done instead.

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::*;

/// Asks `view` to draw again once the frame being drawn is done, from an
/// element's prepaint or paint.
pub fn after_frame(view: EntityId, cx: &mut App) {
    cx.defer(move |cx| cx.notify(view));
}

/// A canvas over its parent that keeps the parent's bounds in `bounds`, and
/// draws `view` again when they change so that it lays out by them.
pub fn measure(bounds: Rc<Cell<Bounds<Pixels>>>, view: EntityId) -> impl IntoElement {
    canvas(
        move |area, _, cx| {
            if bounds.replace(area) != area {
                after_frame(view, cx);
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    // Named, not globbed: a glob brings in the kit's `test` macro in place
    // of the built-in one its expansion uses.
    use gpui_kit::{
        Bounds, Context, IntoElement, ParentElement as _, Pixels, Render, Styled as _,
        TestAppContext, Window, div, px, size,
    };

    /// A view as wide as its window that shows what it measured itself to.
    struct Measuring {
        bounds: Rc<Cell<Bounds<Pixels>>>,
        drawn_with: Vec<Pixels>,
    }

    impl Render for Measuring {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            self.drawn_with.push(self.bounds.get().size.width);
            div()
                .relative()
                .size_full()
                .child(super::measure(self.bounds.clone(), cx.entity_id()))
        }
    }

    #[gpui_kit::test]
    fn a_view_draws_again_with_the_width_it_measured(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, _| Measuring {
            bounds: Rc::default(),
            drawn_with: Vec::new(),
        });
        cx.run_until_parked();
        let first = view.read_with(cx, |view, _| view.bounds.get().size.width);
        assert!(first > px(0.));
        // The frame that measured drew with nothing measured yet; the next
        // one draws with what it measured, without any other event.
        assert_eq!(
            view.read_with(cx, |view, _| view.drawn_with.last().copied()),
            Some(first)
        );

        cx.simulate_resize(size(first + px(200.), px(400.)));
        cx.run_until_parked();
        let wider = view.read_with(cx, |view, _| view.bounds.get().size.width);
        assert_eq!(wider, first + px(200.));
        assert_eq!(
            view.read_with(cx, |view, _| view.drawn_with.last().copied()),
            Some(wider)
        );
    }

    #[gpui_kit::test]
    fn a_view_that_measures_the_same_draws_no_more(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, _| Measuring {
            bounds: Rc::default(),
            drawn_with: Vec::new(),
        });
        cx.run_until_parked();
        let drawn = view.read_with(cx, |view, _| view.drawn_with.len());
        cx.run_until_parked();
        assert_eq!(view.read_with(cx, |view, _| view.drawn_with.len()), drawn);
    }
}
