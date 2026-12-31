//! Where the picture of a screen is drawn. A device's screen or a mirrored
//! window can show in the panel, in the floating player or in a window of
//! its own, and each place measures its space and places input by itself.

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::*;
use tern_devices::device::TouchPhase;
use tern_devices::device_frame::Rect;

/// Asks to float the screen a panel shows over the conversation.
pub struct Float;

/// Asks to show the screen a panel shows in a window of its own.
pub struct OpenWindow;

/// An element that takes `rect` of its parent.
pub(crate) fn placed(rect: Rect) -> Div {
    div()
        .absolute()
        .left(px(rect.x))
        .top(px(rect.y))
        .w(px(rect.width))
        .h(px(rect.height))
}

/// One place a screen is drawn in.
#[derive(Clone, Default)]
pub struct Place {
    /// The space the picture can take, as last laid out.
    pub area: Rc<Cell<Size<Pixels>>>,
    /// Where the picture was last drawn, in its window's coordinates.
    pub bounds: Rc<Cell<Bounds<Pixels>>>,
}

impl Place {
    /// A canvas over its parent that measures the space. A new size lays
    /// out `entity` again, and nothing else.
    pub fn measure(&self, entity: EntityId) -> impl IntoElement {
        let area = self.area.clone();
        canvas(
            move |bounds, _, cx| {
                // The panel draws again once this frame is done: a notify
                // while the window draws is dropped, which left the picture
                // at the old size after the panel opened or was resized.
                if area.replace(bounds.size) != bounds.size {
                    tern_ui::redraw::after_frame(entity, cx);
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
    }

    /// A canvas over the picture that keeps where it was drawn.
    pub fn track(&self) -> impl IntoElement {
        let bounds = self.bounds.clone();
        canvas(move |area, _, _| bounds.set(area), |_, _, _, _| {})
            .absolute()
            .top_0()
            .left_0()
            .size_full()
    }

    /// A canvas over the picture that keeps a drag that began on it, as a
    /// browser's pointer capture does upstream. Its moves and its release
    /// reach `touch` wherever the pointer goes, off the picture and out of
    /// the window too, so the device sees the finger move on and lift. A
    /// listener on the picture alone hears only what happens over it: a
    /// swipe that left it froze at the edge and never ended, which held the
    /// list under it and lost the fling.
    ///
    /// The press stays the picture's own. A move without the button down
    /// means the release went elsewhere, so it ends the touch.
    pub fn capture_drag<V: 'static>(
        &self,
        view: WeakEntity<V>,
        touch: fn(&mut V, TouchPhase, Point<Pixels>, Bounds<Pixels>, &mut Context<V>),
    ) -> impl IntoElement {
        let bounds = self.bounds.clone();
        canvas(
            |_, _, _| {},
            move |_, _, window, _| {
                let (moved, released) = (view.clone(), view);
                let (moved_at, released_at) = (bounds.clone(), bounds);
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                    if phase != DispatchPhase::Capture {
                        return;
                    }
                    let phase = match event.pressed_button {
                        Some(MouseButton::Left) => TouchPhase::Move,
                        _ => TouchPhase::End,
                    };
                    let _ = moved.update(cx, |view, cx| {
                        touch(view, phase, event.position, moved_at.get(), cx)
                    });
                });
                window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture && event.button == MouseButton::Left {
                        let _ = released.update(cx, |view, cx| {
                            touch(view, TouchPhase::End, event.position, released_at.get(), cx)
                        });
                    }
                });
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::{
        Bounds, Context, Entity, InteractiveElement as _, IntoElement, Modifiers, MouseButton,
        MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement as _, Pixels, Point, Render,
        Styled as _, TestAppContext, VisualTestContext, Window, div, point, px,
    };
    use tern_devices::device::TouchPhase;

    use super::Place;

    /// A picture at the window's top left, 200 by 200, that notes what
    /// reaches its touch handler.
    struct Picture {
        place: Place,
        seen: Vec<(TouchPhase, Point<Pixels>)>,
    }

    impl Picture {
        fn touch(
            &mut self,
            phase: TouchPhase,
            position: Point<Pixels>,
            _: Bounds<Pixels>,
            _: &mut Context<Self>,
        ) {
            self.seen.push((phase, position));
        }
    }

    impl Render for Picture {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(
                div()
                    .id("picture")
                    .relative()
                    .w(px(200.))
                    .h(px(200.))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, event: &MouseDownEvent, _, cx| {
                            this.touch(TouchPhase::Begin, event.position, Bounds::default(), cx)
                        }),
                    )
                    .child(self.place.track())
                    .child(
                        self.place
                            .capture_drag(cx.entity().downgrade(), Self::touch),
                    ),
            )
        }
    }

    fn press(cx: &mut VisualTestContext, at: Point<Pixels>) {
        cx.simulate_event(MouseDownEvent {
            button: MouseButton::Left,
            position: at,
            modifiers: Modifiers::default(),
            click_count: 1,
            first_mouse: false,
        });
    }

    fn drag(cx: &mut VisualTestContext, at: Point<Pixels>, held: bool) {
        cx.simulate_event(MouseMoveEvent {
            position: at,
            pressed_button: held.then_some(MouseButton::Left),
            modifiers: Modifiers::default(),
        });
    }

    fn release(cx: &mut VisualTestContext, at: Point<Pixels>) {
        cx.simulate_event(MouseUpEvent {
            button: MouseButton::Left,
            position: at,
            modifiers: Modifiers::default(),
            click_count: 1,
        });
    }

    fn picture(cx: &mut TestAppContext) -> (Entity<Picture>, &mut VisualTestContext) {
        let (picture, cx) = cx.add_window_view(|_, _| Picture {
            place: Place::default(),
            seen: Vec::new(),
        });
        cx.run_until_parked();
        (picture, cx)
    }

    fn phases(picture: &Entity<Picture>, cx: &mut VisualTestContext) -> Vec<TouchPhase> {
        picture.read_with(cx, |picture, _| {
            picture.seen.iter().map(|(phase, _)| *phase).collect()
        })
    }

    #[gpui_kit::test]
    fn a_drag_that_leaves_the_picture_moves_on_and_ends_where_it_is_released(
        cx: &mut TestAppContext,
    ) {
        let (picture, cx) = picture(cx);
        press(cx, point(px(100.), px(150.)));
        drag(cx, point(px(100.), px(120.)), true);
        drag(cx, point(px(100.), px(260.)), true);
        drag(cx, point(px(320.), px(300.)), true);
        release(cx, point(px(320.), px(300.)));
        assert_eq!(
            phases(&picture, cx),
            [
                TouchPhase::Begin,
                TouchPhase::Move,
                TouchPhase::Move,
                TouchPhase::Move,
                TouchPhase::End,
            ]
        );
        let last = picture.read_with(cx, |picture, _| picture.seen.last().unwrap().1);
        assert_eq!(last, point(px(320.), px(300.)));
    }

    #[gpui_kit::test]
    fn a_move_without_the_button_ends_a_drag_whose_release_went_elsewhere(cx: &mut TestAppContext) {
        let (picture, cx) = picture(cx);
        press(cx, point(px(100.), px(100.)));
        drag(cx, point(px(400.), px(100.)), false);
        assert_eq!(phases(&picture, cx), [TouchPhase::Begin, TouchPhase::End]);
    }
}
