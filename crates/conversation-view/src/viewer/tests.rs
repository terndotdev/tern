use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::component::Theme;
use gpui_kit::{
    AnyElement, App, AppContext as _, Background, Context, Entity, Hsla, Image, ImageFormat,
    ImageSource, IntoElement, ParentElement as _, Pixels, Point, Render, RenderImage, Styled as _,
    Subscription, TestAppContext, VisualTestContext, Window, div, point, px, rgb, size,
};
use tempfile::TempDir;
use tern_conversation::image_viewer::Extent;
use tern_ui::Sends;

use super::{Close, ImageViewer, Load};
use crate::images::{self, ImageAsk, ImageHost, Images, Items, SentImages, ViewerItem};

mod diagrams;
mod zoom;

type Under = Box<dyn Fn(&App) -> AnyElement>;

/// A conversation that shows its viewer, and what is under it.
struct View {
    under: Option<Under>,
    viewer: Option<(Entity<ImageViewer>, Subscription)>,
    images: Images,
}

impl View {
    fn open_viewer(
        &mut self,
        items: Items,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let viewer = cx.new(|cx| ImageViewer::new(items, index, self.images.clone(), cx));
        viewer.read(cx).focus_handle().focus(window, cx);
        let closed = cx.subscribe(&viewer, |this, _, _: &Close, cx| {
            this.viewer = None;
            cx.notify();
        });
        self.viewer = Some((viewer, closed));
        cx.notify();
    }
}

impl ImageHost for View {
    fn images(&self) -> &Images {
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
    let take = |view: &mut View, ask, window: &mut Window, cx: &mut Context<View>| {
        if let ImageAsk::View { items, index } = ask {
            view.open_viewer(items, index, window, cx);
        }
    };
    cx.add_window_view(|window, cx| View {
        under: None,
        viewer: None,
        images: Images {
            asks: Sends::new(cx.weak_entity(), window.window_handle(), |ask| ask, take),
            sent: SentImages::default(),
        },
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
            Some(Load::Ready(loaded)) => loaded.pixels.clone(),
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

/// What the viewer draws the image on screen from now: the conversation's
/// small one of `item`, or its own.
fn on_screen(
    view: &Entity<View>,
    item: &ViewerItem,
    cx: &mut VisualTestContext,
) -> Arc<RenderImage> {
    view.read_with(cx, |view, cx| {
        let viewer = view.viewer.as_ref().unwrap().0.read(cx);
        let picture = viewer.picture(viewer.gallery.index(), cx).unwrap();
        assert_eq!(picture.natural, Extent::new(WHOLE.0 as f32, WHOLE.1 as f32));
        match picture.source {
            ImageSource::Render(pixels) => pixels,
            _ => images::held_small(item, cx).unwrap(),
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
        let items: Items = Rc::from([item.clone()]);
        view.update(cx, |view, cx| view.open_viewer(items, 0, window, cx));
        window.draw(cx).clear(cx);
    });
    let small = on_screen(&view, &item, cx);
    assert_eq!(dimensions(&small), (954, 596));
    cx.run_until_parked();
    let whole = on_screen(&view, &item, cx);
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
    open(&view, std::slice::from_ref(&item), cx);
    assert_eq!(dimensions(&on_screen(&view, &item, cx)), (954, 596));
}

// An SVG showed in a square whatever its shape, with empty room at two sides.
#[gpui_kit::test]
fn an_svg_file_shows_in_its_own_shape_from_the_start(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (view, cx) = window(cx);
    let path = folder.path().join("wide.svg");
    let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="333" height="100"/>"#;
    std::fs::write(&path, svg).unwrap();
    let item = ViewerItem::file(path);
    draw_small(&view, &item, cx);
    let natural = |cx: &mut VisualTestContext| {
        view.read_with(cx, |view, cx| {
            let viewer = view.viewer.as_ref().unwrap().0.read(cx);
            viewer.picture(0, cx).unwrap().natural
        })
    };
    cx.update(|window, cx| {
        let items: Items = Rc::from([item.clone()]);
        view.update(cx, |view, cx| view.open_viewer(items, 0, window, cx));
        window.draw(cx).clear(cx);
    });
    assert_eq!(natural(cx), Extent::new(333., 100.));
    cx.run_until_parked();
    assert_eq!(natural(cx), Extent::new(333., 100.));
    assert_eq!(dimensions(&drawn(&view, 0, cx)), (2560, 769));
    let small = cx.debug_bounds("thumbnail-picture").unwrap().size;
    assert_eq!(small, size(px(238.), px(238.)));
}

#[gpui_kit::test]
fn an_attachment_is_freed_with_the_viewer_too(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (view, cx) = window(cx);
    let bytes = std::fs::read(file(&folder, "a.png").local_file().unwrap()).unwrap();
    let image = Arc::new(Image::from_bytes(ImageFormat::Png, bytes));
    let item = ViewerItem {
        name: "a.png".into(),
        source: images::Source::Image(image.clone()),
        location: None,
    };
    open(&view, &[item], cx);
    let whole = drawn(&view, 0, cx);
    assert_eq!(dimensions(&whole), WHOLE);
    cx.simulate_keystrokes("escape");
    assert_freed(whole, cx);
    // Nor is it left in GPUI's own cache, which lets go of nothing.
    assert!(!cx.update(|_, cx| image.is_asset_cached(cx)));
}

/// The tooltip's fill, which nothing else in the window has.
const TOOLTIP: u32 = 0x7a135e;

/// A picture in the conversation that opens the viewer, with the pointer moved
/// onto it.
fn point_at_picture<'a>(
    folder: &TempDir,
    cx: &'a mut TestAppContext,
) -> (
    Entity<View>,
    Items,
    Point<Pixels>,
    &'a mut VisualTestContext,
) {
    let (view, cx) = window(cx);
    let items: Items = Rc::from([file(folder, "one.png")]);
    cx.update(|_, cx| {
        Theme::global_mut(cx).tokens.popover = Hsla::from(rgb(TOOLTIP)).into();
        images::preload(&items[0], cx);
    });
    let shown = items.clone();
    let asks = view.read_with(cx, |view, _| view.images.asks.clone());
    let picture = move |cx: &App| {
        let most = Extent::new(480., 480.);
        let cell = images::thumbnail("image".into(), &shown[0], most, cx)
            .map(|cell| images::viewable(cell, &shown, 0, &asks));
        div().children(cell).into_any_element()
    };
    draw(&view, picture, cx);
    let middle = cx.debug_bounds("thumbnail-picture").unwrap().center();
    cx.simulate_mouse_move(middle, None, Default::default());
    (view, items, middle, cx)
}

/// Whether the next frame has a tooltip. No timer runs before it.
fn tooltip_shows(cx: &mut VisualTestContext) -> bool {
    cx.update(next_frame_has_tooltip)
}

fn next_frame_has_tooltip(window: &mut Window, cx: &mut App) -> bool {
    window.refresh();
    window.draw(cx).clear(cx);
    let fill: Background = rgb(TOOLTIP).into();
    window
        .painted_quads()
        .iter()
        .any(|quad| quad.background == fill)
}

fn wait(milliseconds: u64, cx: &mut VisualTestContext) {
    cx.executor()
        .advance_clock(Duration::from_millis(milliseconds));
    cx.run_until_parked();
}

/// Opens the viewer with the pointer still, and says whether the first frame
/// that has the viewer has a tooltip.
fn tooltip_shows_as_viewer_opens(
    view: &Entity<View>,
    items: Items,
    cx: &mut VisualTestContext,
) -> bool {
    cx.update(|window, cx| {
        view.update(cx, |view, cx| view.open_viewer(items, 0, window, cx));
        next_frame_has_tooltip(window, cx)
    })
}

// The path of the picture stayed over the viewer until the pointer left the
// place where the small picture was.
#[gpui_kit::test]
fn the_tooltip_of_a_picture_goes_in_the_first_frame_of_the_viewer(cx: &mut TestAppContext) {
    let folder = TempDir::new().unwrap();
    let (view, items, middle, cx) = point_at_picture(&folder, cx);
    wait(600, cx);
    assert!(tooltip_shows(cx));

    assert!(!tooltip_shows_as_viewer_opens(&view, items, cx));
    assert!(cx.debug_bounds("image-viewer").is_some());

    let beside = middle + point(px(2.), px(0.));
    cx.simulate_mouse_move(beside, None, Default::default());
    wait(600, cx);
    assert!(!tooltip_shows(cx));
}

// A pointer that moved a little after the click had the path come up over the
// viewer half a second later.
#[gpui_kit::test]
fn a_tooltip_still_to_come_does_not_show_over_the_viewer(cx: &mut TestAppContext) {
    let folder = TempDir::new().unwrap();
    let (view, items, _, cx) = point_at_picture(&folder, cx);
    wait(200, cx);
    assert!(!tooltip_shows(cx));

    assert!(!tooltip_shows_as_viewer_opens(&view, items, cx));
    wait(600, cx);
    assert!(!tooltip_shows(cx));
}

#[gpui_kit::test]
fn a_picture_has_its_tooltip_again_once_the_viewer_closed(cx: &mut TestAppContext) {
    let folder = TempDir::new().unwrap();
    let (view, items, middle, cx) = point_at_picture(&folder, cx);
    wait(600, cx);
    open(&view, &items, cx);
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(cx.debug_bounds("image-viewer").is_none());
    assert!(!tooltip_shows(cx));

    let beside = middle + point(px(2.), px(0.));
    cx.simulate_mouse_move(beside, None, Default::default());
    wait(400, cx);
    assert!(!tooltip_shows(cx));
    wait(200, cx);
    assert!(tooltip_shows(cx));
}
