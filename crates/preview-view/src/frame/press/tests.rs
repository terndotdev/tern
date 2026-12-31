use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::{
    AppContext as _, Context, Entity, IntoElement, Modifiers, MouseButton, ParentElement as _,
    Render, ScrollDelta, ScrollEvent, Styled as _, Subscription, TestAppContext, VisualTestContext,
    Window, div, point, px, size,
};
use tern_preview::host::HostEvent;
use tern_preview::page::{Measured, News};
use tern_preview::testing::{Calls, FakeWebView, Heard, asks_for_files};
use tokio::sync::mpsc;

use super::WAITS;
use crate::frame::{FrameEvent, PageFrame};
use crate::host::Host;

/// A page 40px from the left of a window and 100px from its top.
struct View {
    frame: Entity<PageFrame>,
    told: Rc<RefCell<Vec<FrameEvent>>>,
    _told: Subscription,
}

impl Render for View {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .pt(px(100.))
            .pl(px(40.))
            .child(self.frame.clone())
    }
}

/// The page while it loads, and what its web view is told of the button.
fn loading(cx: &mut TestAppContext) -> (Entity<View>, Calls, &mut VisualTestContext) {
    cx.update(gpui_kit::component::init);
    let (web_view, calls) = FakeWebView::new();
    let (view, cx) = cx.add_window_view(|window, cx| {
        let host = Host {
            web_view: Box::new(web_view),
            page: None,
            #[cfg(any(target_os = "linux", windows))]
            raster: None,
        };
        let (_, events) = mpsc::unbounded_channel();
        let frame = cx.new(|cx| PageFrame::over(host, events, "".into(), 300., window, cx));
        let told = Rc::new(RefCell::new(Vec::new()));
        let hears = told.clone();
        let _told = cx.subscribe(&frame, move |_, _, event: &FrameEvent, _| {
            hears.borrow_mut().push(event.clone());
        });
        View { frame, told, _told }
    });
    cx.simulate_resize(size(px(640.), px(480.)));
    tell(&view, cx, |frame, cx| frame.receive(HostEvent::Ready, cx));
    calls.borrow_mut().clear();
    (view, calls, cx)
}

fn tell(
    view: &Entity<View>,
    cx: &mut VisualTestContext,
    tell: impl FnOnce(&mut PageFrame, &mut Context<PageFrame>),
) {
    let frame = view.read_with(cx, |view, _| view.frame.clone());
    frame.update(cx, tell);
    cx.run_until_parked();
}

/// The page is drawn, and its web view shows it.
fn draw(view: &Entity<View>, cx: &mut VisualTestContext) {
    let measured = Measured {
        height: 300.,
        width: 600.,
    };
    tell(view, cx, |frame, cx| {
        frame.learn(News::Height(measured), cx)
    });
    assert!(view.read_with(cx, |view, cx| view.frame.read(cx).is_shown()));
}

/// The page's scripts ran.
fn run(view: &Entity<View>, cx: &mut VisualTestContext) {
    tell(view, cx, |frame, cx| frame.learn(News::Ready, cx));
}

/// What the page was told of the button since the last look.
fn pressed(calls: &Calls) -> Vec<String> {
    let mut calls = calls.borrow_mut();
    let calls = std::mem::take(&mut *calls).into_iter();
    calls
        .filter(|call| {
            ["Press", "Drag", "Release"]
                .iter()
                .any(|does| call.starts_with(does))
        })
        .collect()
}

#[gpui_kit::test]
fn a_drag_begun_before_the_page_showed_turns_it_once_it_does(cx: &mut TestAppContext) {
    let (view, calls, cx) = loading(cx);
    let left = MouseButton::Left;
    cx.simulate_mouse_down(point(px(140.), px(150.)), left, Modifiers::none());
    cx.simulate_mouse_move(point(px(150.), px(160.)), left, Modifiers::none());
    // Its scripts would not hear a press as soon as it shows.
    draw(&view, cx);
    assert!(pressed(&calls).is_empty());
    run(&view, cx);
    assert_eq!(
        pressed(&calls),
        ["Press (100.0, 50.0)", "Drag (110.0, 60.0)"]
    );
    // The window goes on taking the drag, past the page too.
    cx.simulate_mouse_move(point(px(20.), px(450.)), left, Modifiers::none());
    cx.simulate_mouse_up(point(px(20.), px(450.)), left, Modifiers::none());
    cx.simulate_mouse_move(point(px(200.), px(200.)), None, Modifiers::none());
    assert_eq!(
        pressed(&calls),
        ["Drag (-20.0, 350.0)", "Release (-20.0, 350.0)"]
    );
}

#[gpui_kit::test]
fn a_click_made_before_the_page_showed_clicks_it_once(cx: &mut TestAppContext) {
    let (view, calls, cx) = loading(cx);
    cx.simulate_click(point(px(140.), px(150.)), Modifiers::none());
    assert!(!view.read_with(cx, |view, cx| view.frame.read(cx).is_pressed()));
    run(&view, cx);
    draw(&view, cx);
    assert_eq!(
        pressed(&calls),
        ["Press (100.0, 50.0)", "Release (100.0, 50.0)"]
    );
    view.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    assert!(pressed(&calls).is_empty());
}

#[gpui_kit::test]
fn a_page_that_took_too_long_does_not_get_the_press(cx: &mut TestAppContext) {
    for (waited, gets) in [(WAITS, 2), (WAITS + Duration::from_nanos(1), 0)] {
        let (view, calls, cx) = loading(cx);
        cx.simulate_click(point(px(140.), px(150.)), Modifiers::none());
        cx.executor().advance_clock(waited);
        run(&view, cx);
        draw(&view, cx);
        assert_eq!(pressed(&calls).len(), gets, "after {waited:?}");
    }
}

#[gpui_kit::test]
fn a_page_that_did_not_load_forgets_the_press(cx: &mut TestAppContext) {
    let (view, calls, cx) = loading(cx);
    let left = MouseButton::Left;
    cx.simulate_mouse_down(point(px(140.), px(150.)), left, Modifiers::none());
    tell(&view, cx, |frame, cx| {
        frame.receive(HostEvent::Unavailable, cx)
    });
    assert!(!view.read_with(cx, |view, cx| view.frame.read(cx).is_pressed()));
    assert!(pressed(&calls).is_empty());
}

#[gpui_kit::test]
fn a_page_in_the_conversation_gets_no_files(cx: &mut TestAppContext) {
    let (view, _, cx) = loading(cx);
    let heard = Heard::default();
    let asks = HostEvent::Files(asks_for_files(&heard));
    tell(&view, cx, |frame, cx| frame.receive(asks, cx));
    assert!(!cx.did_prompt_for_paths());
    assert_eq!(heard.take(), [Vec::<std::path::PathBuf>::new()]);
}

#[gpui_kit::test]
fn the_wheel_over_a_page_that_loads_scrolls_what_holds_it(cx: &mut TestAppContext) {
    let (view, _, cx) = loading(cx);
    cx.simulate_event(ScrollEvent {
        position: point(px(140.), px(150.)),
        delta: ScrollDelta::Lines(point(0., -2.)),
        ..ScrollEvent::default()
    });
    let told = view.read_with(cx, |view, _| view.told.take());
    assert_eq!(told, [FrameEvent::Wheel(px(-40.))]);
}

#[gpui_kit::test]
fn a_missing_runtime_cannot_reload_an_attachment(cx: &mut TestAppContext) {
    let (view, _, cx) = loading(cx);
    tell(&view, cx, |frame, cx| {
        frame.receive(HostEvent::WebView2Missing, cx);
        assert!(matches!(
            frame.state,
            crate::frame::State::Failed { retry: false, .. }
        ));
    });
}
