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
    use gpui_kit::{
        Context, IntoElement, ParentElement as _, Render, Styled as _, Window, base::Popup, div, px,
    };

    struct WithMenu(Entity<PreviewPanel>);

    impl Render for WithMenu {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            // The popup starts above the panel's clip and crosses into
            // the page. Its original top corners must stay above the page.
            div()
                .size_full()
                .child(
                    div()
                        .absolute()
                        .top(px(90.))
                        .left_0()
                        .right_0()
                        .bottom_0()
                        .overflow_hidden()
                        .child(self.0.clone()),
                )
                .child(
                    div().absolute().top(px(20.)).left(px(80.)).child(
                        Popup::new("menu", div().size(px(20.))).content(div().size(px(180.))),
                    ),
                )
        }
    }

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
        assert!(panel.session.borrow().page_shows());
    });
    cx.update(|window, cx| {
        window.replace_root(cx, |_, _| WithMenu(child.panel.clone()));
    });
    cx.run_until_parked();
    // The popup measures its trigger before placing its surface.
    for _ in 0..2 {
        cx.update(|window, cx| window.simulate_next_frame(cx));
        cx.run_until_parked();
    }
    assert!(
        child
            .calls
            .borrow()
            .iter()
            .any(|call| call == "clip dialog and menu 180x180"),
        "{:?}",
        child.calls.borrow()
    );
    child.panel.update_in(cx, |panel, _, cx| {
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
    let image = child.panel.update_in(cx, |panel, window, cx| {
        let image = panel.overlay.as_ref().unwrap().image.clone().unwrap();
        assert_eq!(image.as_bytes(0).unwrap(), [56, 34, 12, 255]);
        assert!(window.has_image_atlas_entry(&image));
        panel.set_visibility(true, false, cx);
        assert!(panel.overlay.is_none());
        assert!(panel.session.borrow().page_shows());
        image
    });
    cx.run_until_parked();
    // What the frame let go of goes with the next update.
    cx.update(|_, _| {});
    assert!(!cx.update(|window, _| window.has_image_atlas_entry(&image)));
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

#[test]
fn a_menu_keeps_its_own_corners_where_it_crosses_the_page() {
    use super::super::dialog::menu_bounds;
    use gpui_kit::{Bounds, point, px, size};

    let rect = |x, y, w, h| Bounds::new(point(px(x), px(y)), size(px(w), px(h)));
    let viewport = rect(0., 0., 1920., 1200.);
    let page = rect(261., 713., 1137., 279.);
    for menu in [
        rect(365.5, 682., 240., 188.),  // top
        rect(80., 740., 182., 160.),    // one point at the left
        rect(1397., 760., 200., 180.),  // one point at the right
        rect(1100., 991., 200., 180.),  // one point at the bottom
        rect(260.5, 712.5, 200., 180.), // part of each curve is visible
        rect(261., 713., 1137., 279.),  // exactly flush
        rect(511., 760., 230., 160.),   // fully inside
    ] {
        let hole = menu_bounds(page, viewport, |p| menu.contains(&p)).unwrap();
        for (actual, expected) in [
            (hole.left(), menu.left()),
            (hole.top(), menu.top()),
            (hole.right(), menu.right()),
            (hole.bottom(), menu.bottom()),
        ] {
            for scale in [1., 1.25, 1.5, 2.] {
                assert_eq!(
                    (f32::from(actual) * scale).round(),
                    (f32::from(expected) * scale).round()
                );
            }
        }
    }
    for menu in [
        rect(61., 713., 200., 120.),
        rect(1398., 713., 200., 120.),
        rect(350., 593., 200., 120.),
        rect(350., 992., 200., 120.),
    ] {
        assert!(menu_bounds(page, viewport, |p| menu.contains(&p)).is_none());
    }
    assert!(menu_bounds(Bounds::default(), viewport, |_| true).is_none());
}

#[gpui_kit::test]
fn answering_a_prompt_under_a_menu_keeps_input_in_the_window(cx: &mut TestAppContext) {
    let (mut child, cx) = child(cx);
    prompt(&child, cx);
    child.panel.update_in(cx, |panel, _, cx| {
        panel.set_visibility(true, true, cx);
    });
    cx.run_until_parked();
    child.panel.update_in(cx, |panel, _, cx| {
        assert!(panel.session.borrow().page_shows());
        assert!(child.pictures.try_recv().is_err());
        assert!(panel.answer_dialog(false, None, cx));
    });
    cx.run_until_parked();
    let picture = child.pictures.try_recv().unwrap();
    assert!(
        !child
            .calls
            .borrow()
            .iter()
            .any(|call| call == "cover false")
    );
    child.panel.update_in(cx, |panel, _, cx| {
        panel.set_visibility(true, false, cx);
        assert!(panel.session.borrow().page_shows());
    });
    cx.run_until_parked();
    assert!(picture.is_closed());
}
