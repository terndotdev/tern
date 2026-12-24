use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, ImageSource, IntoElement,
    ParentElement as _, Pixels, Point, Render, RenderImage, Styled as _, Subscription,
    TestAppContext, VisualTestContext, Window, div, img,
};
use tempfile::TempDir;
use tern_conversation::image_viewer::Extent;

use super::{Close, ImageViewer, Load};
use crate::images::{self, ImageHost, Items, SentImages, ViewerItem};

type Under = Box<dyn Fn(&App) -> AnyElement>;

/// A conversation that shows its viewer, and what is under it.
struct View {
    under: Option<Under>,
    viewer: Option<(Entity<ImageViewer<View>>, Subscription)>,
    images: SentImages,
}

impl ImageHost for View {
    fn open_viewer(
        &mut self,
        items: Items,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (sent, view) = (self.images.clone(), cx.weak_entity());
        let viewer = cx.new(|cx| ImageViewer::new(items, index, sent, view, cx));
        viewer.read(cx).focus_handle().focus(window, cx);
        let closed = cx.subscribe(&viewer, |this, _, _: &Close, cx| {
            this.viewer = None;
            cx.notify();
        });
        self.viewer = Some((viewer, closed));
        cx.notify();
    }

    fn open_image_menu(
        &mut self,
        _: Items,
        _: usize,
        _: bool,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) {
    }

    fn sent_images(&self) -> &SentImages {
        &self.images
    }
}

impl Render for View {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let viewer = self.viewer.as_ref().map(|(viewer, _)| viewer.clone());
        let under = self.under.as_ref().map(|under| under(cx));
        div().size_full().children(under).children(viewer)
    }
}

fn window(cx: &mut TestAppContext) -> (Entity<View>, &mut VisualTestContext) {
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        super::init(cx);
    });
    cx.add_window_view(|_, _| View {
        under: None,
        viewer: None,
        images: SentImages::default(),
    })
}

/// How large the images are, more than the conversation shows of one.
const WHOLE: (u32, u32) = (1200, 750);

/// An image file `name` in `folder`, as a link names one.
fn file(folder: &TempDir, name: &str) -> ViewerItem {
    let path: PathBuf = folder.path().join(name);
    image::RgbaImage::new(WHOLE.0, WHOLE.1).save(&path).unwrap();
    ViewerItem::file(path)
}

/// Draws `under` in the conversation.
fn draw(
    view: &Entity<View>,
    under: impl Fn(&App) -> AnyElement + 'static,
    cx: &mut VisualTestContext,
) {
    view.update(cx, |view, cx| {
        view.under = Some(Box::new(under));
        cx.notify();
    });
    cx.run_until_parked();
}

/// Draws `item` in the conversation, as an answer does.
fn draw_small(view: &Entity<View>, item: &ViewerItem, cx: &mut VisualTestContext) {
    cx.update(|_, cx| images::preload(item, cx));
    let item = item.clone();
    let most = Extent::new(480., 480.);
    let small = move |cx: &App| {
        let cell = images::thumbnail("image".into(), &item, most, cx);
        div().children(cell).into_any_element()
    };
    draw(view, small, cx);
}

/// Opens the viewer at the first of `items`, as a click on a link does.
fn open(view: &Entity<View>, items: &[ViewerItem], cx: &mut VisualTestContext) {
    let items: Items = Rc::from(items);
    view.update_in(cx, |view, window, cx| {
        view.open_viewer(items, 0, window, cx)
    });
    cx.run_until_parked();
}

/// What the viewer drew the image at `index` from, which the window holds.
fn drawn(view: &Entity<View>, index: usize, cx: &mut VisualTestContext) -> Arc<RenderImage> {
    let pixels = view.read_with(cx, |view, cx| {
        let (viewer, _) = view.viewer.as_ref().unwrap();
        match viewer.read(cx).loads.get(&index) {
            Some(Load::Ready(loaded)) => loaded.pixels.clone().unwrap(),
            _ => panic!("the image at {index} is not read"),
        }
    });
    assert!(holds(&pixels, cx));
    pixels
}

/// Whether the window holds `image` in the GPU's memory.
fn holds(image: &RenderImage, cx: &mut VisualTestContext) -> bool {
    cx.update(|window, _| window.has_image_atlas_entry(image))
}

/// Fails unless nothing holds `image` but the caller.
fn assert_freed(image: Arc<RenderImage>, cx: &mut VisualTestContext) {
    assert!(!holds(&image, cx));
    let left = Arc::downgrade(&image);
    drop(image);
    assert!(left.upgrade().is_none());
}

/// What the viewer draws the image on screen from now.
fn on_screen(view: &Entity<View>, cx: &mut VisualTestContext) -> Arc<RenderImage> {
    view.read_with(cx, |view, cx| {
        let viewer = view.viewer.as_ref().unwrap().0.read(cx);
        let picture = viewer.picture(viewer.gallery.index(), cx);
        match picture.map(|picture| picture.source) {
            Some(ImageSource::Render(pixels)) => pixels,
            _ => panic!("the viewer draws no image"),
        }
    })
}

fn dimensions(pixels: &RenderImage) -> (u32, u32) {
    let size = pixels.size(0);
    (size.width.0 as u32, size.height.0 as u32)
}

#[gpui_kit::test]
fn the_viewer_holds_only_the_image_on_screen(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (view, cx) = window(cx);
    open(&view, &[file(&folder, "a.png"), file(&folder, "b.png")], cx);
    let first = drawn(&view, 0, cx);
    assert_eq!(dimensions(&first), WHOLE);
    cx.simulate_keystrokes("right");
    let second = drawn(&view, 1, cx);
    assert_freed(first, cx);
    cx.simulate_keystrokes("escape");
    assert!(view.read_with(cx, |view, _| view.viewer.is_none()));
    assert_freed(second, cx);
}

#[gpui_kit::test]
fn an_image_opened_in_place_of_another_frees_it(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (view, cx) = window(cx);
    open(&view, &[file(&folder, "a.png")], cx);
    let before = drawn(&view, 0, cx);
    open(&view, &[file(&folder, "b.png")], cx);
    drawn(&view, 0, cx);
    assert_freed(before, cx);
}

#[gpui_kit::test]
fn an_image_shows_at_once_and_then_with_every_pixel(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (view, cx) = window(cx);
    let item = file(&folder, "a.png");
    draw_small(&view, &item, cx);

    // The frame it opens on, before anything more is read.
    cx.update(|window, cx| {
        let items: Items = Rc::from([item]);
        view.update(cx, |view, cx| view.open_viewer(items, 0, window, cx));
        window.draw(cx).clear(cx);
    });
    let small = on_screen(&view, cx);
    assert_eq!(dimensions(&small), (954, 596));
    cx.run_until_parked();
    let whole = on_screen(&view, cx);
    assert_eq!(dimensions(&whole), WHOLE);

    cx.simulate_keystrokes("escape");
    assert_freed(whole, cx);
    assert!(holds(&small, cx));
}

#[gpui_kit::test]
fn an_image_deleted_since_the_conversation_drew_it_still_shows(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (view, cx) = window(cx);
    let item = file(&folder, "a.png");
    draw_small(&view, &item, cx);
    std::fs::remove_file(item.local_file().unwrap()).unwrap();
    open(&view, &[item], cx);
    assert_eq!(dimensions(&on_screen(&view, cx)), (954, 596));
}

#[gpui_kit::test]
fn an_image_a_markdown_preview_draws_too_outlives_the_viewer(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (view, cx) = window(cx);
    let item = file(&folder, "a.png");
    let path = item.local_file().unwrap().to_string_lossy().into_owned();
    let preview = move |_: &App| img(images::markdown_image(&path, None, true)).into_any_element();
    draw(&view, preview, cx);
    open(&view, &[item], cx);
    let shared = drawn(&view, 0, cx);
    cx.simulate_keystrokes("escape");
    assert!(view.read_with(cx, |view, _| view.viewer.is_none()));
    assert!(holds(&shared, cx));
}
