use std::io::Cursor;

use gpui_kit::{Context, Entity, TestAppContext, VisualTestContext};
use tern_conversation::outbox::{Intent, LocalAttachment, Sent};
use tern_protocol::ids::{MessageId, ThreadId};

use super::super::testing::show_sent;
use super::ThreadView;
use tern_conversation_view::images::SentImage;

fn png() -> Vec<u8> {
    let mut bytes = Vec::new();
    image::RgbaImage::new(8, 4)
        .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)
        .unwrap();
    bytes
}

/// A thread view with `first` open, which asked for the images `asked`.
fn view<'a>(
    asked: &[&'static str],
    cx: &'a mut TestAppContext,
) -> (Entity<ThreadView>, &'a mut VisualTestContext) {
    cx.update(gpui_kit::component::init);
    let (view, cx) = cx.add_window_view(ThreadView::alone);
    view.update(cx, |view, cx| {
        view.go(Some(ThreadId("first".into())), cx);
        for id in asked {
            let images = &view.images(cx).sent;
            (images.borrow_mut()).insert((*id).into(), SentImage::Loading);
        }
    });
    (view, cx)
}

/// The images held, and whether each is there.
fn held(view: &Entity<ThreadView>, cx: &mut VisualTestContext) -> Vec<(String, bool)> {
    view.read_with(cx, |view, cx| {
        let images = view.images(cx).sent.borrow();
        let mut held: Vec<_> = (images.iter())
            .map(|(id, image)| (id.to_string(), matches!(image, SentImage::Ready(..))))
            .collect();
        held.sort();
        held
    })
}

/// Puts a message to the open thread, with the image `id`, on its way.
fn send(view: &mut ThreadView, id: &str, cx: &mut Context<ThreadView>) {
    let image = LocalAttachment {
        id: id.to_owned(),
        name: "a.png".into(),
        image: true,
    };
    let sent = Sent::new(
        ThreadId("first".into()),
        MessageId("message".into()),
        "Look".into(),
        vec![image],
        Intent::Turn,
        "2026-12-24T00:00:00Z".into(),
    );
    show_sent(view, vec![sent], cx);
    let images = &view.images(cx).sent;
    (images.borrow_mut()).insert(id.to_owned().into(), SentImage::Loading);
}

#[gpui_kit::test]
fn another_thread_lets_go_of_the_images_of_the_one_before(cx: &mut TestAppContext) {
    let (view, cx) = view(&["shown", "late"], cx);
    view.update(cx, |view, cx| {
        view.attachment_bytes("shown".into(), Ok(png()), cx);
        send(view, "local", cx);
        view.go(Some(ThreadId("second".into())), cx);
        // Asked for in the thread before, it comes after the reader left.
        view.attachment_bytes("late".into(), Ok(png()), cx);
    });
    // The server cannot send that of a message on its way.
    assert_eq!(held(&view, cx), [("local".to_owned(), false)]);
}

#[gpui_kit::test]
fn a_new_connection_asks_again_only_for_what_did_not_come(cx: &mut TestAppContext) {
    let (view, cx) = view(&["shown", "asked", "refused"], cx);
    view.update(cx, |view, cx| {
        view.attachment_bytes("shown".into(), Ok(png()), cx);
        view.attachment_bytes("refused".into(), Err("offline".into()), cx);
        view.reset(cx);
    });
    assert_eq!(held(&view, cx), [("shown".to_owned(), true)]);
}
