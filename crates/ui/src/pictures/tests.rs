use std::cell::Cell;
use std::io::Cursor;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::{
    Context, Image, ImageFormat, ImageSource, InteractiveElement as _, IntoElement, Modifiers,
    MouseButton, ParentElement as _, Render, RenderImage, Styled as _, Task, TestAppContext,
    VisualTestContext, Window, div, img, point, px, size,
};

use super::{Decoded, Key, OUT_OF_SIGHT, SMALL, cover, cover_key, draw, get, replace};

/// Pictures by number, those `shown` of which it draws, each on its own row.
/// A click shows none, as opening another thread from the sidebar does.
struct View {
    shown: Vec<u32>,
    /// How many pixels each has a side.
    side: u32,
    /// How often one was decoded.
    decoded: Rc<Cell<usize>>,
}

fn key(number: u32) -> Key {
    Key::new("test", number)
}

fn decoded(side: u32) -> Decoded {
    let pixels = image::RgbaImage::new(side, side);
    Decoded::new(Arc::new(RenderImage::new(vec![image::Frame::new(pixels)])))
}

impl Render for View {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (side, count) = (self.side, self.decoded.clone());
        let rows = self.shown.iter().map(move |&number| {
            let count = count.clone();
            let source = ImageSource::from(move |window: &mut Window, cx: &mut gpui_kit::App| {
                draw(key(number), (side, side), window, cx, |_| {
                    count.set(count.get() + 1);
                    Task::ready(Some(decoded(side)))
                })
                .source()
            });
            div()
                .id(("row", number as usize))
                .child(img(source).size(px(20.)))
        });
        div()
            .size_full()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.shown.clear();
                    cx.notify();
                }),
            )
            .children(rows.collect::<Vec<_>>())
    }
}

/// A window whose pictures are `side` pixels a side, with none shown.
fn window(side: u32, cx: &mut TestAppContext) -> (gpui_kit::Entity<View>, &mut VisualTestContext) {
    let (view, cx) = cx.add_window_view(|_, _| View {
        shown: Vec::new(),
        side,
        decoded: Rc::default(),
    });
    cx.simulate_resize(size(px(800.), px(600.)));
    (view, cx)
}

fn show(view: &gpui_kit::Entity<View>, shown: &[u32], cx: &mut VisualTestContext) {
    view.update(cx, |view, cx| {
        view.shown = shown.to_vec();
        cx.notify();
    });
    cx.run_until_parked();
    // What the frame let go of is heard of after it.
    cx.update(|_, _| {});
}

fn held(number: u32, cx: &mut VisualTestContext) -> Option<Arc<RenderImage>> {
    cx.update(|_, cx| get(key(number), cx).pixels)
}

fn on_gpu(pixels: &RenderImage, cx: &mut VisualTestContext) -> bool {
    cx.update(|window, _| window.has_image_atlas_entry(pixels))
}

/// So large that four fit out of sight, and a fifth does not.
const QUARTER: u32 = 2_048;

#[gpui_kit::test]
fn the_picture_out_of_sight_longest_goes_past_the_budget(cx: &mut TestAppContext) {
    assert_eq!(4 * (QUARTER * QUARTER * 4) as usize, OUT_OF_SIGHT);
    let (view, cx) = window(QUARTER, cx);
    for number in 0..4 {
        show(&view, &[number], cx);
    }
    // Back in sight and away again, the first is now the latest to go.
    show(&view, &[0], cx);
    show(&view, &[4], cx);
    assert!((0..5).all(|number| held(number, cx).is_some()));
    let oldest = Arc::downgrade(&held(1, cx).unwrap());

    show(&view, &[], cx);
    assert!(oldest.upgrade().is_none());
    assert!(
        [0, 2, 3, 4]
            .iter()
            .all(|&number| held(number, cx).is_some())
    );
    // Its size outlives it, for the place it takes.
    let natural = cx.update(|_, cx| get(key(1), cx).natural);
    assert_eq!(natural, Some(size(QUARTER as f32, QUARTER as f32)));

    // Drawn again, it is decoded again, and the others were not.
    show(&view, &[1], cx);
    assert!(held(1, cx).is_some());
    assert_eq!(view.read_with(cx, |view, _| view.decoded.get()), 6);
}

#[gpui_kit::test]
fn pictures_in_sight_stay_whatever_they_take(cx: &mut TestAppContext) {
    let (view, cx) = window(QUARTER, cx);
    let all = [0, 1, 2, 3, 4, 5];
    show(&view, &all, cx);
    let drawn = all.map(|number| held(number, cx).unwrap());
    assert!(drawn.iter().all(|pixels| on_gpu(pixels, cx)));
    // A frame drawn for something else changes nothing.
    view.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    assert!(drawn.iter().all(|pixels| on_gpu(pixels, cx)));
    assert_eq!(view.read_with(cx, |view, _| view.decoded.get()), all.len());
}

#[gpui_kit::test]
fn a_picture_out_of_sight_leaves_the_gpu_in_the_click_that_hid_it(cx: &mut TestAppContext) {
    let (view, cx) = window(512, cx);
    show(&view, &[0, 1], cx);
    let drawn = [0, 1].map(|number| held(number, cx).unwrap());
    assert!(drawn.iter().all(|pixels| on_gpu(pixels, cx)));
    cx.simulate_click(point(px(400.), px(400.)), Modifiers::none());
    assert!(!drawn.iter().any(|pixels| on_gpu(pixels, cx)));
    // The pixels stay for the reader to come back to.
    show(&view, &[0], cx);
    assert!(on_gpu(&drawn[0], cx));
    assert_eq!(view.read_with(cx, |view, _| view.decoded.get()), 2);
}

#[gpui_kit::test]
fn a_small_picture_goes_after_every_large_one(cx: &mut TestAppContext) {
    let (view, cx) = window(128, cx);
    assert_eq!(128 * 128 * 4, SMALL);
    show(&view, &[100], cx);
    let small = held(100, cx).unwrap();
    view.update(cx, |view, _| view.side = QUARTER);
    for number in 0..6 {
        show(&view, &[number], cx);
    }
    assert!(held(0, cx).is_none());
    assert!(on_gpu(&small, cx));
}

#[gpui_kit::test]
fn a_picture_replaced_while_it_is_decoded_shows_the_new_one(cx: &mut TestAppContext) {
    let (view, cx) = window(300, cx);
    show(&view, &[0], cx);
    let before = Arc::downgrade(&held(0, cx).unwrap());
    // More pixels are asked for, of a file written again before they come.
    view.update(cx, |view, cx| {
        view.side = 600;
        cx.notify();
    });
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        replace(key(0), Some(decoded(200)), cx);
    });
    cx.run_until_parked();
    let now = held(0, cx).unwrap();
    assert_eq!(now.size(0).width.0, 200);
    assert!(before.upgrade().is_none());
}

/// An image of a noisy kind, `width` by `height`, with its bytes at hand.
fn attachment(width: u32, height: u32) -> Arc<Image> {
    let mut bytes = Vec::new();
    image::RgbaImage::from_fn(width, height, |x, y| {
        image::Rgba([x as u8, y as u8, (x ^ y) as u8, 255])
    })
    .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)
    .unwrap();
    Arc::new(Image::from_bytes(ImageFormat::Png, bytes))
}

/// Draws an attachment as a tile and as a chip.
struct Attached(Arc<Image>, bool);

impl Render for Attached {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let place = |side| cover(&self.0, size(px(side), px(side)));
        div()
            .size_full()
            .child(img(place(13.)).size(px(13.)))
            .children(self.1.then(|| img(place(64.)).size(px(64.))))
    }
}

#[gpui_kit::test]
fn an_attachment_is_held_once_as_large_as_it_is_drawn(cx: &mut TestAppContext) {
    let image = attachment(1_200, 600);
    let (view, cx) = cx.add_window_view(|_, _| Attached(image.clone(), false));
    let pixels = |cx: &mut VisualTestContext| {
        let pixels = cx
            .update(|_, cx| get(cover_key(&image), cx).pixels)
            .unwrap();
        (pixels.size(0).width.0, pixels.size(0).height.0)
    };
    cx.run_until_parked();
    // Its shorter side covers the place, at two pixels a point.
    assert_eq!(pixels(cx), (52, 26));
    view.update(cx, |view, cx| {
        view.1 = true;
        cx.notify();
    });
    cx.run_until_parked();
    assert_eq!(pixels(cx), (256, 128));
    // GPUI's own cache, which lets go of nothing, never sees it.
    assert!(!cx.update(|_, cx| image.is_asset_cached(cx)));
}
