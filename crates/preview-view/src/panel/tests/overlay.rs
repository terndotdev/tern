use super::{
    Calls, Entity, FakeWebView, HostEvent, PreviewPanel, TestAppContext, VisualTestContext, init,
    target,
};
use gpui_kit::Focusable as _;
use image::ImageEncoder as _;
use tern_preview::host::{Answer, Frame};
use tern_protocol::preview_automation::{Dialog, DialogKind};
use tokio::sync::mpsc::{self, UnboundedReceiver};

struct Child {
    panel: Entity<PreviewPanel>,
    pictures: UnboundedReceiver<Answer<Vec<u8>>>,
    calls: Calls,
}

fn child(cx: &mut TestAppContext) -> (Child, &mut VisualTestContext) {
    init(cx);
    let (send, pictures) = mpsc::unbounded_channel();
    let (mut view, calls) = FakeWebView::new();
    view.covers = true;
    view.pictures = Some(send);
    let (events, receiver) = mpsc::unbounded_channel();
    let (panel, cx) = cx.add_window_view(|window, cx| {
        tern_ui::theme::install(cx);
        PreviewPanel::with_view(Box::new(view), None, receiver, window, cx)
    });
    panel.update_in(cx, |panel, window, cx| {
        panel.receive(HostEvent::Ready, window, cx);
        panel.set_shown(true, cx);
        panel.open(target(), window, cx);
        panel.session.borrow_mut().set_frame(Some(Frame {
            width: 400.,
            height: 300.,
            ..Frame::default()
        }));
        assert!(!panel.session.borrow().page_shows());
        panel.receive(HostEvent::Committed, window, cx);
        panel.focus_page(window, cx);
    });
    drop(events);
    cx.run_until_parked();
    calls.borrow_mut().clear();
    (
        Child {
            panel,
            pictures,
            calls,
        },
        cx,
    )
}

fn prompt(child: &Child, cx: &mut VisualTestContext) {
    child.panel.update_in(cx, |panel, window, cx| {
        panel.receive(
            HostEvent::Dialog(Dialog {
                kind: DialogKind::Prompt,
                message: "Name this draft".into(),
                default_value: "Field notes".into(),
            }),
            window,
            cx,
        );
    });
    cx.run_until_parked();
}

#[gpui_kit::test]
fn a_prompt_returns_its_focus_before_its_input_leaves_the_window(cx: &mut TestAppContext) {
    let (child, cx) = child(cx);
    prompt(&child, cx);
    child.panel.update_in(cx, |panel, window, cx| {
        window.focus(&panel.dialog_input.focus_handle(cx), cx);
        assert!(panel.answer_dialog(true, Some("Draft".into()), cx));
    });
    cx.run_until_parked();
    child.panel.update_in(cx, |panel, window, _| {
        assert!(panel.focus.is_focused(window));
        assert!(panel.session.borrow().page_shows());
    });
}

#[gpui_kit::test]
fn closing_a_menu_over_a_prompt_keeps_the_page_covered(cx: &mut TestAppContext) {
    let (mut child, cx) = child(cx);
    prompt(&child, cx);
    assert!(child.pictures.try_recv().is_err());
    assert!(
        child
            .calls
            .borrow()
            .iter()
            .any(|call| call == "clip dialog")
    );
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(2));
    cx.run_until_parked();
    child.panel.update_in(cx, |panel, _, cx| {
        assert!(panel.session.borrow().page_shows());
        panel.set_visibility(true, true, cx);
        assert!(!panel.session.borrow().page_shows());
        panel.set_visibility(true, false, cx);
        assert!(panel.session.borrow().page_shows());
        assert!(panel.overlay.is_some());
        assert!(child.pictures.try_recv().is_err());
        assert!(
            !child
                .calls
                .borrow()
                .iter()
                .any(|call| call == "cover false")
        );
        assert!(panel.answer_dialog(false, None, cx));
    });
    cx.run_until_parked();
    child.panel.update_in(cx, |panel, _, _| {
        assert!(panel.overlay.is_none());
        assert!(panel.session.borrow().page_shows());
    });
}

fn png() -> Vec<u8> {
    let mut bytes = Vec::new();
    image::codecs::png::PngEncoder::new(&mut bytes)
        .write_image(&[12, 34, 56, 255], 1, 1, image::ExtendedColorType::Rgba8)
        .unwrap();
    bytes
}

#[gpui_kit::test]
fn a_child_gives_up_input_before_its_picture_takes_its_place(cx: &mut TestAppContext) {
    let (mut child, cx) = child(cx);
    child.panel.update_in(cx, |panel, _, cx| {
        panel.set_visibility(true, true, cx);
        assert!(panel.session.borrow().page_shows());
        assert_eq!(*child.calls.borrow(), ["cover true"]);
    });
    child.pictures.try_recv().unwrap().send(Ok(png())).unwrap();
    cx.run_until_parked();
    child.panel.update_in(cx, |panel, _, cx| {
        let image = panel.overlay.as_ref().unwrap().image.as_ref().unwrap();
        assert_eq!(image.as_bytes(0).unwrap(), [56, 34, 12, 255]);
        panel.set_visibility(true, false, cx);
        assert!(panel.overlay.is_none());
        assert!(panel.session.borrow().page_shows());
    });
    cx.run_until_parked();
    assert!(
        child
            .calls
            .borrow()
            .iter()
            .any(|call| call == "cover false")
    );
    assert!(
        !child
            .calls
            .borrow()
            .iter()
            .any(|call| call.starts_with("load "))
    );
}

#[gpui_kit::test]
fn reopening_or_leaving_the_tab_drops_an_outstanding_picture(cx: &mut TestAppContext) {
    let (mut child, cx) = child(cx);
    child.panel.update_in(cx, |panel, _, cx| {
        panel.set_visibility(true, true, cx);
        panel.set_visibility(true, false, cx);
        panel.set_visibility(true, true, cx);
    });
    let old = child.pictures.try_recv().unwrap();
    let current = child.pictures.try_recv().unwrap();
    let _ = old.send(Ok(png()));
    cx.run_until_parked();
    child.panel.update_in(cx, |panel, _, cx| {
        assert!(panel.overlay.as_ref().unwrap().image.is_none());
        panel.set_shown(false, cx);
    });
    let _ = current.send(Ok(png()));
    cx.run_until_parked();
    child.panel.update_in(cx, |panel, _, _| {
        assert!(panel.overlay.is_none());
        assert!(!panel.session.borrow().page_shows());
    });
}

#[gpui_kit::test]
fn a_missing_or_late_picture_never_blocks_the_menu_or_steals_focus(cx: &mut TestAppContext) {
    let (mut child, cx) = child(cx);
    for late in [false, true] {
        child
            .panel
            .update_in(cx, |panel, _, cx| panel.set_visibility(true, true, cx));
        let answer = child.pictures.try_recv().unwrap();
        cx.run_until_parked();
        if late {
            cx.executor()
                .advance_clock(std::time::Duration::from_secs(2));
        } else {
            answer.send(Ok(Vec::new())).unwrap();
        }
        cx.run_until_parked();
        child.panel.update_in(cx, |panel, window, cx| {
            assert!(!panel.session.borrow().page_shows());
            panel.focus_address_bar(window, cx);
            panel.set_shown(true, cx);
            assert!(panel.session.borrow().page_shows());
        });
        cx.run_until_parked();
        assert!(!child.calls.borrow().iter().any(|call| call == "focus"));
    }
}

#[gpui_kit::test]
fn a_new_document_invalidates_a_captured_page(cx: &mut TestAppContext) {
    let (mut child, cx) = child(cx);
    child
        .panel
        .update_in(cx, |panel, _, cx| panel.set_visibility(true, true, cx));
    child.pictures.try_recv().unwrap().send(Ok(png())).unwrap();
    cx.run_until_parked();
    child.panel.update_in(cx, |panel, window, cx| {
        assert!(panel.overlay.as_ref().unwrap().image.is_some());
        panel.receive(HostEvent::Committed, window, cx);
        assert!(panel.overlay.as_ref().unwrap().image.is_none());
        assert!(!panel.session.borrow().page_shows());
        panel.set_shown(true, cx);
        assert!(panel.session.borrow().page_shows());
    });
}
