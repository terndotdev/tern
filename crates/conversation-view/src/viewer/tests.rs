use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::{
    AppContext as _, Context, Entity, IntoElement, ParentElement as _, Pixels, Point, Render,
    RenderImage, Styled as _, Subscription, TestAppContext, VisualTestContext, Window, div,
};
use tempfile::TempDir;

use super::{Close, ImageViewer, Load};
use crate::images::{self, ImageHost, Items, SentImages, ViewerItem};

/// A conversation that shows only its viewer.
struct View {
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
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let viewer = self.viewer.as_ref().map(|(viewer, _)| viewer.clone());
        div().size_full().children(viewer)
    }
}

fn window(cx: &mut TestAppContext) -> (Entity<View>, &mut VisualTestContext) {
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        super::init(cx);
    });
    cx.add_window_view(|_, _| View {
        viewer: None,
        images: SentImages::default(),
    })
}

/// An image file `name` in `folder`, as a link names one.
fn file(folder: &TempDir, name: &str) -> ViewerItem {
    let path: PathBuf = folder.path().join(name);
    image::RgbaImage::new(64, 64).save(&path).unwrap();
    ViewerItem::file(path)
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

#[gpui_kit::test]
fn closing_the_viewer_frees_every_image_it_read(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (view, cx) = window(cx);
    open(&view, &[file(&folder, "a.png"), file(&folder, "b.png")], cx);
    let first = drawn(&view, 0, cx);
    cx.simulate_keystrokes("right");
    let second = drawn(&view, 1, cx);
    cx.simulate_keystrokes("escape");
    assert!(view.read_with(cx, |view, _| view.viewer.is_none()));
    assert_freed(first, cx);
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
fn an_image_the_conversation_draws_too_outlives_the_viewer(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (view, cx) = window(cx);
    let item = file(&folder, "a.png");
    cx.update(|_, cx| images::preload(&item, cx));
    cx.run_until_parked();
    open(&view, &[item], cx);
    let shared = drawn(&view, 0, cx);
    cx.simulate_keystrokes("escape");
    assert!(view.read_with(cx, |view, _| view.viewer.is_none()));
    assert!(holds(&shared, cx));
}
