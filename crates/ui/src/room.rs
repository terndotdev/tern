//! Drawing a part of a view by the room there is for it.
//!
//! A view draws before the window knows how large it is. One laid out by what
//! it measured in the frame before ([`redraw::measure`](crate::redraw::measure))
//! has nothing to go by in its first frame, and jumps in the second. What
//! [`in_room`] draws is made once its place in the same frame is known.

use gpui_kit::*;

/// An element that fills its parent with what `make` makes for the bounds it
/// has there. Its size cannot depend on what is in it.
///
/// `make` runs after the view that has it was drawn, so it reaches the view
/// through `cx.processor`.
pub fn in_room<E: IntoElement>(
    make: impl Fn(Bounds<Pixels>, &mut Window, &mut App) -> E + 'static,
) -> impl IntoElement {
    in_room_settled(make, |_| true)
}

/// As [`in_room`], for what knows how it has to look only once it is laid out,
/// such as with a button where a text turns out to be cut. Unless `settled`
/// says that it was made that way, `make` makes it again before it shows.
pub fn in_room_settled<E: IntoElement>(
    make: impl Fn(Bounds<Pixels>, &mut Window, &mut App) -> E + 'static,
    settled: impl Fn(&App) -> bool + 'static,
) -> impl IntoElement {
    let lay_out = move |room: Bounds<Pixels>, window: &mut Window, cx: &mut App| {
        let mut child = make(room, window, cx).into_any_element();
        child.prepaint_as_root(room.origin, room.size.into(), window, cx);
        child
    };
    canvas(
        move |room, window, cx| {
            let first = window.transact(|window| {
                let child = lay_out(room, window, cx);
                // A screen reader was told of it, which cannot be taken back:
                // the next frame has it right.
                match settled(cx) || window.is_a11y_active() {
                    true => Ok(child),
                    false => Err(()),
                }
            });
            first.unwrap_or_else(|()| lay_out(room, window, cx))
        },
        |_, mut child, window, cx| child.paint(window, cx),
    )
    .size_full()
}

#[cfg(test)]
mod tests {
    // Named, not globbed: a glob brings in the kit's `test` macro in place
    // of the built-in one its expansion uses.
    use gpui_kit::{
        AppContext as _, Bounds, Context, InteractiveElement as _, IntoElement, ParentElement as _,
        Pixels, Render, Styled as _, TestAppContext, Window, div, point, px, size,
    };

    use super::in_room;

    /// A view that draws half as wide as the room under its header.
    #[derive(Default)]
    struct Half {
        rooms: Vec<Bounds<Pixels>>,
    }

    impl Render for Half {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let half = cx.processor(|view: &mut Self, room: Bounds<Pixels>, _, _| {
                view.rooms.push(room);
                div()
                    .debug_selector(|| "half".into())
                    .w(room.size.width / 2.)
                    .h(px(10.))
            });
            div()
                .size_full()
                .flex()
                .flex_col()
                .child(div().flex_none().h(px(40.)))
                .child(div().flex_1().min_h_0().child(in_room(half)))
        }
    }

    #[gpui_kit::test]
    fn the_first_frame_is_laid_out_by_the_room_there_is(cx: &mut TestAppContext) {
        let window = cx.add_empty_window();
        let view = window.update(|_, cx| cx.new(|_| Half::default()));
        let area = size(px(600.), px(300.));
        window.draw(point(px(0.), px(0.)), area, |_, _| {
            div().size_full().child(view.clone())
        });
        let room = Bounds::new(point(px(0.), px(40.)), size(px(600.), px(260.)));
        assert_eq!(view.read_with(window, |view, _| view.rooms.clone()), [room]);
        assert_eq!(
            window.debug_bounds("half"),
            Some(Bounds::new(room.origin, size(px(300.), px(10.))))
        );
    }
}
