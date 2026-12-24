//! Letting go of the pictures a view drew.
//!
//! A window keeps the pixels it drew of a [`RenderImage`] in the GPU's memory
//! until it is told to drop them, whether or not the picture itself is still
//! held. So a view that makes pictures of its own drops each once it is done
//! with it, with [`drop_image`], or draws it with [`while_drawn`], which does
//! so once the picture is out of sight.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::{App, ElementId, Global, RenderImage, Window};

/// Frees what every window keeps of `image` in the GPU's memory, once the
/// update under way is done. Call it from anywhere, a window's own events
/// too, and only for a picture nothing draws any more: one that is drawn
/// again goes back into its window's memory.
///
/// [`App::drop_image`] alone skips the window whose event is being handled,
/// since GPUI takes that window out of the app's until the event is, and the
/// picture then stays in it until the window closes.
pub fn drop_image(image: Arc<RenderImage>, cx: &mut App) {
    cx.defer(move |cx| cx.drop_image(image, None));
}

/// Keeps `image` in the GPU's memory only while an element draws it: call it
/// from the element's drawing each time. Once no window's frame holds such an
/// element any more, as when it is scrolled away or its view goes, the windows
/// let go of the picture, which goes back in should it be drawn again.
pub fn while_drawn(image: &Arc<RenderImage>, window: &mut Window, cx: &mut App) {
    let drawn = Drawn("texture", image.id.0 as u64);
    let image = image.clone();
    drawn.here(window, cx, move |cx| {
        drop_unless_drawn(drawn, image.clone(), cx);
    });
}

/// [`drop_image`], unless something draws `drawn`, which shows `image`, again
/// by the time the update under way is done.
pub(crate) fn drop_unless_drawn(drawn: Drawn, image: Arc<RenderImage>, cx: &mut App) {
    cx.defer(move |cx| {
        if !drawn.is_drawn(cx) {
            cx.drop_image(image, None);
        }
    });
}

/// What elements draw, by its kind and its id among them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct Drawn(pub &'static str, pub u64);

/// How many elements in the windows' frames draw each thing. Shared, and not
/// written as a global is, since a view that draws something would then count
/// as changed whenever something else came or went.
#[derive(Default, Clone)]
struct Places(Rc<RefCell<HashMap<Drawn, usize>>>);

impl Global for Places {}

/// The state of an element that draws something. GPUI keeps it for as long as
/// the element is in its window's frame, one drawn from its cache included.
struct Place;

impl Drawn {
    /// Counts the element being drawn among those that draw this, and calls
    /// `gone` once the last of them left its window's frame.
    pub fn here(self, window: &mut Window, cx: &mut App, gone: impl Fn(&mut App) + 'static) {
        let place = ElementId::NamedInteger(self.0.into(), self.1);
        window.use_keyed_state(place, cx, |_, cx| {
            if !cx.has_global::<Places>() {
                cx.set_global(Places::default());
            }
            let places = cx.global::<Places>().clone();
            *places.0.borrow_mut().entry(self).or_default() += 1;
            cx.on_release(move |_, cx| {
                if places.leave(self) {
                    gone(cx);
                }
            })
            .detach();
            Place
        });
    }

    /// Whether an element in a window's frame draws this.
    pub fn is_drawn(self, cx: &App) -> bool {
        (cx.try_global::<Places>()).is_some_and(|places| places.0.borrow().contains_key(&self))
    }
}

impl Places {
    /// Counts one element less that draws `drawn`. Whether it was the last.
    fn leave(&self, drawn: Drawn) -> bool {
        let mut places = self.0.borrow_mut();
        let Some(count) = places.get_mut(&drawn) else {
            return false;
        };
        *count -= 1;
        if *count > 0 {
            return false;
        }
        places.remove(&drawn);
        true
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    // Named, not globbed: a glob brings in the kit's `test` macro in place
    // of the built-in one its expansion uses.
    use gpui_kit::{
        App, Context, InteractiveElement as _, IntoElement, Modifiers, MouseButton,
        ParentElement as _, Render, RenderImage, Styled as _, TestAppContext, VisualTestContext,
        Window, div, img, point, px,
    };

    /// A window that draws a picture while it has one, and drops none itself.
    struct Lends(Option<Arc<RenderImage>>);

    impl Render for Lends {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().children(self.0.clone().map(|image| {
                let shown = move |window: &mut Window, cx: &mut App| {
                    super::while_drawn(&image, window, cx);
                    Some(Ok(image.clone()))
                };
                img(shown).size(px(40.))
            }))
        }
    }

    /// A window that shows a picture until it is clicked.
    struct Shows(Option<Arc<RenderImage>>);

    impl Render for Shows {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        if let Some(image) = this.0.take() {
                            super::drop_image(image, cx);
                        }
                        cx.notify();
                    }),
                )
                .children(self.0.clone().map(|image| img(image).size(px(40.))))
        }
    }

    fn picture() -> Arc<RenderImage> {
        let pixels = image::RgbaImage::new(2, 2);
        Arc::new(RenderImage::new(vec![image::Frame::new(pixels)]))
    }

    #[gpui_kit::test]
    fn a_picture_dropped_in_a_windows_event_leaves_every_window(cx: &mut TestAppContext) {
        let image = picture();
        let [clicked, other] = [0, 1].map(|_| {
            let shown = image.clone();
            cx.add_window(|_, _| Shows(Some(shown)))
        });
        // The other window draws it no more, but its memory still holds it.
        other
            .update(cx, |view, _, cx| {
                view.0 = None;
                cx.notify();
            })
            .unwrap();
        let held = |cx: &mut TestAppContext| {
            [clicked, other].map(|window| {
                let holds = |_: &mut Shows, window: &mut Window, _: &mut Context<Shows>| {
                    window.has_image_atlas_entry(&image)
                };
                window.update(cx, holds).unwrap()
            })
        };
        assert_eq!(held(cx), [true, true]);

        VisualTestContext::from_window(clicked.into(), cx)
            .simulate_click(point(px(10.), px(10.)), Modifiers::none());
        assert_eq!(held(cx), [false, false]);
        let left = Arc::downgrade(&image);
        drop(image);
        assert!(left.upgrade().is_none());
    }

    #[gpui_kit::test]
    fn a_picture_leaves_the_gpu_once_the_last_window_stops_drawing_it(cx: &mut TestAppContext) {
        let image = picture();
        let windows = [0, 1].map(|_| {
            let shown = image.clone();
            cx.add_window(|_, _| Lends(Some(shown)))
        });
        let show = |at: usize, shown: bool, cx: &mut TestAppContext| {
            let shown = shown.then(|| image.clone());
            let change = |view: &mut Lends, _: &mut Window, cx: &mut Context<Lends>| {
                view.0 = shown;
                cx.notify();
            };
            windows[at].update(cx, change).unwrap();
            cx.run_until_parked();
            // What the frame let go of goes with the next update.
            cx.update(|_| {});
        };
        let held = |cx: &mut TestAppContext| {
            windows.map(|window| {
                let holds = |_: &mut Lends, window: &mut Window, _: &mut Context<Lends>| {
                    window.has_image_atlas_entry(&image)
                };
                window.update(cx, holds).unwrap()
            })
        };
        show(0, true, cx);
        assert_eq!(held(cx), [true, true]);
        show(0, false, cx);
        assert!(held(cx)[1]);
        show(1, false, cx);
        assert_eq!(held(cx), [false, false]);
        show(1, true, cx);
        assert_eq!(held(cx), [false, true]);
    }
}
