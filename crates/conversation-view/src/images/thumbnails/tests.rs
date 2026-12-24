use std::path::Path;
use std::sync::Arc;

use gpui_kit::{
    Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _, Render, RenderImage,
    Styled as _, TestAppContext, VisualTestContext, Window, div, px, size,
};
use tern_conversation::image_viewer::Extent;

use super::{Small, Thumbnail, get};
use crate::images::{ViewerItem, preload, thumbnail};

/// A thread that shows `item` at most `most` big, once it has room.
struct View {
    item: ViewerItem,
    most: Option<Extent>,
}

impl Render for View {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let cell = self
            .most
            .and_then(|most| thumbnail("image".into(), &self.item, most, cx));
        div()
            .size_full()
            .children(cell.map(|cell| cell.debug_selector(|| "image".into())))
    }
}

/// An answer's place for an image, 30rem a side.
const ANSWER: Extent = Extent {
    width: 480.,
    height: 480.,
};
/// A step's, 10rem tall.
const STEP: Extent = Extent {
    width: 480.,
    height: 160.,
};

/// A window that holds the image file at `path`, measured and not drawn.
fn window<'a>(
    path: &Path,
    cx: &'a mut TestAppContext,
) -> (Entity<View>, &'a mut VisualTestContext) {
    cx.update(gpui_kit::component::init);
    let item = ViewerItem::file(path.to_owned());
    cx.update(|cx| preload(&item, cx));
    let (view, cx) = cx.add_window_view(|_, _| View { item, most: None });
    cx.simulate_resize(size(px(800.), px(600.)));
    cx.run_until_parked();
    (view, cx)
}

/// Shows the image in a place at most `most` big.
fn show(view: &Entity<View>, most: Extent, cx: &mut VisualTestContext) {
    view.update(cx, |view, cx| {
        view.most = Some(most);
        cx.notify();
    });
    cx.run_until_parked();
}

fn small(view: &Entity<View>, cx: &mut VisualTestContext) -> Small {
    match view.read_with(cx, |view, cx| get(&view.item, cx)) {
        Some(Thumbnail::Ready(small)) => small,
        _ => panic!("the image is not measured"),
    }
}

fn pixels(view: &Entity<View>, cx: &mut VisualTestContext) -> Arc<RenderImage> {
    small(view, cx).pixels.expect("the image is not decoded")
}

fn dimensions(pixels: &RenderImage) -> (i32, i32) {
    let size = pixels.size(0);
    (size.width.0, size.height.0)
}

fn holds(pixels: &RenderImage, cx: &mut VisualTestContext) -> bool {
    cx.update(|window, _| window.has_image_atlas_entry(pixels))
}

/// An image file `width` by `height` in `folder`.
fn file(folder: &tempfile::TempDir, width: u32, height: u32) -> std::path::PathBuf {
    let path = folder.path().join("image.png");
    image::RgbaImage::new(width, height).save(&path).unwrap();
    path
}

#[gpui_kit::test]
fn an_image_no_row_draws_is_measured_and_not_decoded(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (view, cx) = window(&file(&folder, 1200, 750), cx);
    let small = small(&view, cx);
    assert_eq!(small.natural, Extent::new(1200., 750.));
    assert!(small.pixels.is_none());
    assert_eq!(small.asked, (0, 0));
}

#[gpui_kit::test]
fn an_image_is_decoded_for_the_pixels_of_its_place(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (view, cx) = window(&file(&folder, 1200, 750), cx);
    // The frame it is drawn in before its pixels came, then with them.
    cx.update(|window, cx| {
        view.update(cx, |view, _| view.most = Some(ANSWER));
        window.draw(cx).clear(cx);
    });
    let place = cx.debug_bounds("image").unwrap();
    assert_eq!(place.size, size(px(480.), px(300.)));
    assert!(small(&view, cx).pixels.is_none());
    cx.run_until_parked();
    assert_eq!(cx.debug_bounds("image"), Some(place));
    // Two pixels a point within the border, as the test window has.
    let pixels = pixels(&view, cx);
    assert_eq!(dimensions(&pixels), (954, 596));
    assert!(holds(&pixels, cx));
    // The whole place, whose height those pixels fill one for one. A fraction
    // of a point more would blur them.
    let picture = cx.debug_bounds("thumbnail-picture").unwrap();
    assert_eq!(picture.size, size(px(478.), px(298.)));
}

#[gpui_kit::test]
fn a_larger_place_gets_more_pixels_and_a_smaller_one_the_same(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (view, cx) = window(&file(&folder, 1200, 750), cx);
    show(&view, STEP, cx);
    let step = pixels(&view, cx);
    assert_eq!(dimensions(&step), (506, 316));

    show(&view, ANSWER, cx);
    let answer = pixels(&view, cx);
    assert_eq!(dimensions(&answer), (954, 596));
    assert!(!holds(&step, cx));
    let left = Arc::downgrade(&step);
    drop(step);
    assert!(left.upgrade().is_none());

    show(&view, STEP, cx);
    assert!(Arc::ptr_eq(&pixels(&view, cx), &answer));
}

#[gpui_kit::test]
fn an_image_smaller_than_its_place_is_decoded_as_it_is(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (view, cx) = window(&file(&folder, 300, 200), cx);
    show(&view, ANSWER, cx);
    assert_eq!(dimensions(&pixels(&view, cx)), (300, 200));
    let place = cx.debug_bounds("image").unwrap();
    assert_eq!(place.size, size(px(300.), px(200.)));
}

#[gpui_kit::test]
fn an_image_no_wider_than_its_border_is_laid_out(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (view, cx) = window(&file(&folder, 1, 300), cx);
    show(&view, ANSWER, cx);
    assert_eq!(dimensions(&pixels(&view, cx)), (1, 300));
    let picture = cx.debug_bounds("thumbnail-picture").unwrap();
    assert_eq!(picture.size.height, px(298.));
}

#[gpui_kit::test]
fn an_image_whose_pixels_are_broken_is_not_shown(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let path = file(&folder, 300, 200);
    let bytes = std::fs::read(&path).unwrap();
    std::fs::write(&path, &bytes[..64]).unwrap();
    let (view, cx) = window(&path, cx);
    assert_eq!(small(&view, cx).natural, Extent::new(300., 200.));
    show(&view, ANSWER, cx);
    let state = view.read_with(cx, |view, cx| get(&view.item, cx));
    assert!(matches!(state, Some(Thumbnail::Failed)));
    assert!(cx.debug_bounds("image").is_none());
}
