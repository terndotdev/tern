//! Letting go of the pictures a view drew.
//!
//! A window keeps the pixels it drew of a [`RenderImage`] in the GPU's memory
//! until it is told to drop them, whether or not the picture itself is still
//! held. So a view that makes pictures of its own drops each once it is done
//! with it, with [`drop_image`], or draws it with [`while_drawn`], which does
//! so once the picture is out of sight. One that is likely to come back into
//! sight is drawn as [`Kept`], which the windows hold on to for a while.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::{App, AppContext as _, ElementId, Entity, Global, RenderImage, Window};

/// How much of the GPU's memory the [`Kept`] pictures out of sight may take
/// in all windows together, in bytes. Two tall pages of an agent's take about
/// 53 MiB on a display with two pixels to a point, and a screen of them is
/// always in sight, so a reader who goes back and forth between the two finds
/// both ready.
const UNSEEN: usize = 48 << 20;
/// The least side of a texture GPUI puts pictures in, in pixels.
const TEXTURE: usize = 1024;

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
    let drawn = Drawn::texture(image);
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

/// Pictures of one view that are likely to come back into sight, such as the
/// parts of a page the reader scrolls over. Putting one into the GPU's memory
/// copies all of its pixels while the window draws, which can hold up the
/// frame. So once nothing draws one any more it stays there, among the last
/// [`UNSEEN`] bytes of such pictures. All of them go at once with the last
/// clone of this.
#[derive(Clone, PartialEq)]
pub struct Kept {
    images: Rc<[Arc<RenderImage>]>,
    life: Entity<Life>,
}

/// Lasts for as long as a clone of its [`Kept`].
struct Life;

impl Kept {
    pub fn new(images: Vec<Arc<RenderImage>>, cx: &mut App) -> Self {
        let images: Rc<[_]> = images.into();
        let held = images.clone();
        let life = cx.new(|cx| {
            cx.on_release(move |_: &mut Life, cx| {
                for image in held.iter() {
                    Unseen::of(cx).forget(image);
                    drop_unless_drawn(Drawn::texture(image), image.clone(), cx);
                }
            })
            .detach();
            Life
        });
        Self { images, life }
    }

    pub fn images(&self) -> &[Arc<RenderImage>] {
        &self.images
    }

    /// Keeps the picture `image` of these in the GPU's memory while an element
    /// draws it, and after that for as long as there is room: call it from the
    /// element's drawing each time, as [`while_drawn`].
    pub fn draw(&self, image: &Arc<RenderImage>, window: &mut Window, cx: &mut App) {
        Unseen::of(cx).forget(image);
        let drawn = Drawn::texture(image);
        let (image, life) = (image.clone(), self.life.downgrade());
        drawn.here(window, cx, move |cx| {
            let (image, life) = (image.clone(), life.clone());
            cx.defer(move |cx| {
                if drawn.is_drawn(cx) {
                    return;
                }
                // Asked only now: what holds the pictures may go in the same
                // update as the element that drew them.
                let gone = match life.upgrade() {
                    Some(_) => Unseen::of(cx).keep(image),
                    None => vec![image],
                };
                for image in gone {
                    cx.drop_image(image, None);
                }
            });
        });
    }
}

/// The [`Kept`] pictures in the GPU's memory that nothing draws, in all
/// windows, the one that was drawn last at the end. Shared as [`Places`] is.
#[derive(Default, Clone)]
struct Unseen(Rc<RefCell<VecDeque<Arc<RenderImage>>>>);

impl Global for Unseen {}

impl Unseen {
    fn of(cx: &mut App) -> Self {
        if !cx.has_global::<Self>() {
            cx.set_global(Self::default());
        }
        cx.global::<Self>().clone()
    }

    /// Takes `image` in, and gives back those that have to go for it, the
    /// oldest first.
    fn keep(&self, image: Arc<RenderImage>) -> Vec<Arc<RenderImage>> {
        self.forget(&image);
        let mut images = self.0.borrow_mut();
        images.push_back(image);
        let mut taken: usize = images.iter().map(|image| takes(image)).sum();
        let mut gone = Vec::new();
        while taken > UNSEEN
            && let Some(oldest) = images.pop_front()
        {
            taken -= takes(&oldest);
            gone.push(oldest);
        }
        gone
    }

    fn forget(&self, image: &RenderImage) {
        self.0.borrow_mut().retain(|kept| kept.id != image.id);
    }
}

/// The most of the GPU's memory `image` holds on to, in bytes: that of whole
/// textures, since a small picture can be the last one in its own, which stays
/// for it.
fn takes(image: &RenderImage) -> usize {
    let side = |side: i32| usize::try_from(side).unwrap_or(0).max(TEXTURE);
    (0..image.frame_count())
        .map(|frame| image.size(frame))
        .map(|size| side(size.width.0) * side(size.height.0) * 4)
        .sum()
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
    fn texture(image: &RenderImage) -> Self {
        Self("texture", image.id.0 as u64)
    }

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
        Window, WindowHandle, div, img, point, px,
    };

    use super::{Kept, TEXTURE, UNSEEN};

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

    /// A window that shows one of the pictures it holds, or none.
    struct Album {
        kept: Vec<Kept>,
        shown: Option<usize>,
    }

    impl Render for Album {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let shown = self.shown.and_then(|at| self.kept.get(at)).cloned();
            div().size_full().children(shown.map(|kept| {
                let shown = move |window: &mut Window, cx: &mut App| {
                    let image = &kept.images()[0];
                    kept.draw(image, window, cx);
                    Some(Ok(image.clone()))
                };
                img(shown).size(px(40.))
            }))
        }
    }

    /// Windows with `each` pictures of their own, and the pictures.
    fn albums<const N: usize>(
        each: usize,
        cx: &mut TestAppContext,
    ) -> [(WindowHandle<Album>, Vec<Arc<RenderImage>>); N] {
        std::array::from_fn(|_| {
            let images: Vec<_> = (0..each).map(|_| picture()).collect();
            let own = images.clone();
            let window = cx.add_window(|_, cx| Album {
                kept: (own.into_iter())
                    .map(|image| Kept::new(vec![image], cx))
                    .collect(),
                shown: None,
            });
            (window, images)
        })
    }

    fn change(
        window: WindowHandle<Album>,
        change: impl FnOnce(&mut Album),
        cx: &mut TestAppContext,
    ) {
        window
            .update(cx, |album, _, cx| {
                change(album);
                cx.notify();
            })
            .unwrap();
        cx.run_until_parked();
        // What the frame let go of goes with the next update.
        cx.update(|_| {});
    }

    fn show(window: WindowHandle<Album>, at: impl Into<Option<usize>>, cx: &mut TestAppContext) {
        let at = at.into();
        change(window, |album| album.shown = at, cx);
    }

    /// Which of `images` the window holds in the GPU's memory, by their place.
    fn held(
        window: WindowHandle<Album>,
        images: &[Arc<RenderImage>],
        cx: &mut TestAppContext,
    ) -> Vec<usize> {
        window
            .update(cx, |_, window, _| {
                (0..images.len())
                    .filter(|at| window.has_image_atlas_entry(&images[*at]))
                    .collect()
            })
            .unwrap()
    }

    /// How many small pictures there is room for, each in a texture of its own.
    const ROOM: usize = UNSEEN / (TEXTURE * TEXTURE * 4);

    #[gpui_kit::test]
    fn past_the_limit_the_kept_picture_out_of_sight_the_longest_goes(cx: &mut TestAppContext) {
        let [(window, images)] = albums(ROOM + 2, cx);
        for at in 0..ROOM {
            show(window, at, cx);
        }
        show(window, None, cx);
        assert_eq!(held(window, &images, cx), Vec::from_iter(0..ROOM));
        // Seen again, the first is the last to go.
        show(window, 0, cx);
        show(window, ROOM, cx);
        show(window, ROOM + 1, cx);
        let mut left = vec![0];
        left.extend(2..ROOM + 2);
        assert_eq!(held(window, &images, cx), left);
        // One in sight takes none of the room.
        show(window, None, cx);
        assert_eq!(held(window, &images, cx).len(), ROOM);
    }

    #[gpui_kit::test]
    fn all_windows_share_the_room_for_kept_pictures(cx: &mut TestAppContext) {
        let [(one, ones), (other, others)] = albums(ROOM, cx);
        for at in 0..ROOM {
            show(one, at, cx);
        }
        show(one, None, cx);
        for at in 0..3 {
            show(other, at, cx);
        }
        show(other, None, cx);
        assert_eq!(held(one, &ones, cx), Vec::from_iter(3..ROOM));
        assert_eq!(held(other, &others, cx), [0, 1, 2]);
    }

    #[gpui_kit::test]
    fn kept_pictures_go_at_once_with_what_holds_them(cx: &mut TestAppContext) {
        let [(window, images)] = albums(3, cx);
        for at in [0, 1, 2] {
            show(window, at, cx);
        }
        // One out of sight goes, and makes room.
        change(window, |album| drop(album.kept.remove(0)), cx);
        // The last one is second now, and the one drawn.
        show(window, 1, cx);
        assert_eq!(held(window, &images, cx), [1, 2]);
        // One that is drawn until then too, in the same update.
        change(window, |album| album.kept.clear(), cx);
        assert!(held(window, &images, cx).is_empty());
        let left: Vec<_> = images.iter().map(Arc::downgrade).collect();
        drop(images);
        assert!(left.iter().all(|image| image.upgrade().is_none()));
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
