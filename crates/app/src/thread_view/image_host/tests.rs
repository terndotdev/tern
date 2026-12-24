use std::rc::Rc;

use gpui_kit::{Entity, TestAppContext, VisualTestContext, WeakEntity};
use tern_conversation_view::images::{ImageHost as _, Items, ViewerItem};
use tern_conversation_view::viewer::{self, ImageViewer};

use super::ThreadView;

/// Opens the viewer at an image file, as a file link does.
fn open(
    view: &Entity<ThreadView>,
    folder: &tempfile::TempDir,
    name: &str,
    cx: &mut VisualTestContext,
) -> WeakEntity<ImageViewer<ThreadView>> {
    let path = folder.path().join(name);
    image::RgbaImage::new(64, 64).save(&path).unwrap();
    let items: Items = Rc::from([ViewerItem::file(path)]);
    view.update_in(cx, |view, window, cx| {
        view.open_viewer(items, 0, window, cx)
    });
    cx.run_until_parked();
    view.read_with(cx, |view, _| view.viewer.as_ref().unwrap().0.downgrade())
}

/// The viewer frees the pictures it read as it goes, so nothing may hold it
/// once it is off screen.
#[gpui_kit::test]
fn a_viewer_off_screen_is_held_by_nothing(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        viewer::init(cx);
    });
    let folder = tempfile::tempdir().unwrap();
    let (view, cx) = cx.add_window_view(ThreadView::new);
    let first = open(&view, &folder, "a.png", cx);
    let second = open(&view, &folder, "b.png", cx);
    assert!(first.upgrade().is_none());
    cx.simulate_keystrokes("escape");
    assert!(view.read_with(cx, |view, _| view.viewer.is_none()));
    assert!(second.upgrade().is_none());
}
