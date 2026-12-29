use std::path::Path;
use std::sync::Arc;

use gpui_kit::{
    Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _, Render, RenderImage,
    Styled as _, TestAppContext, VisualTestContext, Window, div, img, px, size,
};
use tern_conversation::image_viewer::Extent;

use super::{Known, LOOKS, Place, entry, get, small};
use crate::images::{ViewerItem, look_again, markdown_image, preload, refresh_previews, thumbnail};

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

/// How large the image is known to be.
fn natural(view: &Entity<View>, cx: &mut VisualTestContext) -> Extent {
    match view.read_with(cx, |view, cx| get(&view.item, cx)) {
        Some(Known::Sized { natural, .. }) => natural,
        known => panic!("the image is {known:?}"),
    }
}

/// What the image is drawn from now.
fn held(view: &Entity<View>, cx: &mut VisualTestContext) -> Option<Arc<RenderImage>> {
    view.read_with(cx, |view, cx| small(&view.item, cx))
        .and_then(|(_, small)| small.pixels)
}

fn pixels(view: &Entity<View>, cx: &mut VisualTestContext) -> Arc<RenderImage> {
    held(view, cx).expect("the image is not decoded")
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
    assert_eq!(natural(&view, cx), Extent::new(1200., 750.));
    assert!(held(&view, cx).is_none());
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
    assert!(held(&view, cx).is_none());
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
    assert_eq!(natural(&view, cx), Extent::new(300., 200.));
    show(&view, ANSWER, cx);
    let state = view.read_with(cx, |view, cx| get(&view.item, cx));
    assert_eq!(state, Some(Known::Failed));
    assert!(cx.debug_bounds("image").is_none());
}

/// Lets the time between two looks at a file pass.
fn wait(cx: &mut VisualTestContext) {
    cx.executor().advance_clock(LOOKS);
    cx.run_until_parked();
}

#[gpui_kit::test]
fn an_image_written_over_another_takes_its_place(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let path = file(&folder, 1200, 750);
    let (view, cx) = window(&path, cx);
    show(&view, ANSWER, cx);
    let before = pixels(&view, cx);

    // A look that finds the file as it was changes nothing.
    cx.update(|_, cx| look_again(cx));
    wait(cx);
    assert!(Arc::ptr_eq(&pixels(&view, cx), &before));

    // Half written, it still shows the one before.
    let whole = {
        file(&folder, 400, 600);
        std::fs::read(&path).unwrap()
    };
    std::fs::write(&path, &whole[..64]).unwrap();
    cx.update(|_, cx| look_again(cx));
    wait(cx);
    assert!(Arc::ptr_eq(&pixels(&view, cx), &before));
    // Then whole, which no other change of the rows says.
    std::fs::write(&path, &whole).unwrap();
    wait(cx);
    assert_eq!(natural(&view, cx), Extent::new(400., 600.));
    assert_eq!(dimensions(&pixels(&view, cx)), (400, 600));
    let place = cx.debug_bounds("image").unwrap();
    assert_eq!(place.size, size(px(320.), px(480.)));
    assert!(!holds(&before, cx));
}

#[gpui_kit::test]
fn an_image_written_while_out_of_sight_shows_as_it_is_now(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let path = file(&folder, 300, 200);
    let (view, cx) = window(&path, cx);
    show(&view, ANSWER, cx);
    view.update(cx, |view, cx| {
        view.most = None;
        cx.notify();
    });
    cx.run_until_parked();
    file(&folder, 200, 100);
    show(&view, ANSWER, cx);
    wait(cx);
    assert_eq!(dimensions(&pixels(&view, cx)), (200, 100));
}

#[gpui_kit::test]
fn an_image_that_was_not_there_yet_shows_once_it_is(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("image.png");
    let (view, cx) = window(&path, cx);
    let state = view.read_with(cx, |view, cx| get(&view.item, cx));
    assert_eq!(state, Some(Known::Failed));
    file(&folder, 300, 200);
    cx.update(|_, cx| look_again(cx));
    wait(cx);
    show(&view, ANSWER, cx);
    assert_eq!(dimensions(&pixels(&view, cx)), (300, 200));
}

#[gpui_kit::test]
fn an_image_let_go_out_of_sight_keeps_its_place(cx: &mut TestAppContext) {
    const LARGE: Extent = Extent {
        width: 2_048.,
        height: 2_048.,
    };
    let folder = tempfile::tempdir().unwrap();
    let (view, cx) = window(&file(&folder, 2_048, 1_024), cx);
    show(&view, LARGE, cx);
    let place = cx.debug_bounds("image").unwrap();
    let first = view.read_with(cx, |view, _| view.item.clone());
    // Others as large show in turn, until the first is let go.
    for number in 0..9 {
        let other = folder.path().join(format!("{number}.png"));
        image::RgbaImage::new(2_048, 1_024).save(&other).unwrap();
        view.update(cx, |view, cx| {
            view.item = ViewerItem::file(other);
            preload(&view.item, cx);
        });
        cx.run_until_parked();
        show(&view, LARGE, cx);
    }
    view.update(cx, |view, _| view.item = first);
    assert!(held(&view, cx).is_none());

    // The frame it is back in, before its pixels are.
    cx.update(|window, cx| {
        view.update(cx, |_, cx| cx.notify());
        window.draw(cx).clear(cx);
    });
    assert_eq!(cx.debug_bounds("image"), Some(place));
    cx.run_until_parked();
    assert_eq!(cx.debug_bounds("image"), Some(place));
    assert!(held(&view, cx).is_some());
}

/// Markdown rendered in the file panel, with one image in it.
struct Preview(String);

impl Render for Preview {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .child(img(markdown_image(&self.0, None, true)).debug_selector(|| "whole".into()))
            .flex()
            .items_start()
    }
}

#[gpui_kit::test]
fn a_refresh_reads_the_images_of_a_markdown_preview_again(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let path = file(&folder, 300, 200);
    cx.update(gpui_kit::component::init);
    let shown = path.to_string_lossy().into_owned();
    let (_, cx) = cx.add_window_view(|_, _| Preview(shown));
    cx.run_until_parked();
    // What the preview draws the image from, as large as it is.
    let drawn = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let entry = entry(Place::of(&ViewerItem::file(path.clone())).unwrap(), cx).unwrap();
            let whole = tern_ui::pictures::get(entry.whole, cx).pixels;
            whole
                .filter(|_| !entry.look.gone.get())
                .map(|pixels| dimensions(&pixels))
        })
    };
    assert_eq!(drawn(cx), Some((300, 200)));

    // At once, without the pause between two looks.
    file(&folder, 200, 100);
    cx.update(|_, cx| refresh_previews(cx));
    cx.run_until_parked();
    assert_eq!(drawn(cx), Some((200, 100)));

    // One that is gone goes from the preview, and the conversation still
    // knows what it was.
    std::fs::remove_file(&path).unwrap();
    cx.update(|_, cx| look_again(cx));
    wait(cx);
    assert_eq!(drawn(cx), Some((200, 100)));
    cx.update(|_, cx| refresh_previews(cx));
    cx.run_until_parked();
    assert_eq!(drawn(cx), None);
    assert_eq!(
        cx.debug_bounds("whole").map(|image| image.size.width),
        Some(px(0.))
    );
    let known = cx.update(|_, cx| get(&ViewerItem::file(path.clone()), cx));
    assert!(matches!(known, Some(Known::Sized { .. })));

    // There again, it is back on its own, as one that was not there yet.
    file(&folder, 150, 100);
    cx.update(|window, _| window.refresh());
    wait(cx);
    assert_eq!(drawn(cx), Some((150, 100)));
}
