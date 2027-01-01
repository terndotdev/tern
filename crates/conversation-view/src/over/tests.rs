use std::collections::HashMap;
use std::rc::Rc;

use gpui_kit::{
    AppContext as _, Context, Entity, FocusHandle, IntoElement, ParentElement as _, Render,
    Styled as _, TestAppContext, VisualTestContext, Window, div,
};

use super::{Over, Within};
use crate::images::{ImageAsk, Images, SentImage, SentImages, ViewerItem};
use crate::viewer::{self, ImageViewer};

/// A conversation that holds the image `shown`, and what it has open.
struct View {
    over: Entity<Over>,
    images: Images,
    home: FocusHandle,
}

impl Render for View {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.over.clone())
    }
}

fn window(cx: &mut TestAppContext) -> (Entity<View>, &mut VisualTestContext) {
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        viewer::init(cx);
    });
    cx.add_window_view(|_, cx| {
        let images = ["shown", "other"].map(|id| (id.into(), SentImage::Loading));
        View {
            over: cx.new(|_| Over::default()),
            images: Images::alone(SentImages::new(HashMap::from(images))),
            home: cx.focus_handle(),
        }
    })
}

/// Opens the viewer at the image `shown`, in place of one that was open.
fn open(view: &Entity<View>, cx: &mut VisualTestContext) -> gpui_kit::WeakEntity<ImageViewer> {
    view.update_in(cx, |view, window, cx| {
        let within = Within {
            images: view.images.clone(),
            folder: None,
            home: view.home.clone(),
        };
        let ask = ImageAsk::View {
            items: Rc::from([ViewerItem::sent(&"shown".into(), &"shown.png".into())]),
            index: 0,
        };
        view.over
            .update(cx, |over, cx| over.take(ask, within, window, cx));
    });
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        let over = view.over.read(cx);
        over.viewer.as_ref().unwrap().view.downgrade()
    })
}

/// The images that the conversation holds once it lets go of all that it can.
fn held(view: &Entity<View>, cx: &mut VisualTestContext) -> Vec<String> {
    view.read_with(cx, |view, _| {
        view.images.sent.retain(|_, _| false);
        let images = view.images.sent.borrow();
        images.keys().map(ToString::to_string).collect()
    })
}

/// The viewer frees the pictures it read as it goes, so nothing may hold it once it is off
/// screen.
#[gpui_kit::test]
fn a_viewer_off_screen_is_held_by_nothing(cx: &mut TestAppContext) {
    let (view, cx) = window(cx);
    let first = open(&view, cx);
    let second = open(&view, cx);
    assert!(first.upgrade().is_none());
    assert_eq!(held(&view, cx), ["shown"], "it steps through that alone");
    cx.simulate_keystrokes("escape");
    assert!(view.read_with(cx, |view, cx| view.over.read(cx).viewer.is_none()));
    assert!(second.upgrade().is_none());
    assert!(held(&view, cx).is_empty());
}
