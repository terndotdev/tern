//! A page whose scripts go on drawing it after it is measured.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::{AppContext as _, Entity, Subscription, TestAppContext, VisualTestContext};
use serde_json::{Value, json};
use tern_preview::host::HostEvent;
use tern_preview::page::{LIVE, ROOM};
use tern_preview::testing::{Calls, FakeWebView};
use tokio::sync::mpsc;

use super::super::{LEAVES, Live, PAINTS, Painter};
use super::{PAGE, Pages, Paints, has_picture, has_web_view, host, pages_with, pixels, window};
use crate::frame::{FrameEvent, PageFrame, Picture};

/// A frame of [`Pages`] over a fake web view, and what its page says.
pub(super) struct Page {
    frame: Entity<PageFrame>,
    pub(super) calls: Calls,
    events: mpsc::UnboundedSender<HostEvent>,
    news: Rc<RefCell<Vec<Value>>>,
    /// How tall the page is.
    height: Rc<Cell<f32>>,
}

impl Page {
    fn new(
        pages: &Entity<Pages>,
        makes: impl FnOnce(PageFrame) -> PageFrame,
        cx: &mut VisualTestContext,
    ) -> Self {
        let (mut web_view, calls) = FakeWebView::new();
        let (news, height) = (Rc::new(RefCell::new(Vec::new())), Rc::new(Cell::new(0.)));
        let (says, tall) = (news.clone(), height.clone());
        let width = f32::from(PAGE.width);
        web_view.page = Some(Box::new(move |script, _| match script {
            LIVE if !says.borrow().is_empty() => Ok(json!({ "ok": says.take() }).to_string()),
            ROOM => {
                let tall = tall.get();
                let room = json!({ "width": width, "height": tall, "page": tall, "drawn": true });
                Ok(json!({ "ok": room }).to_string())
            }
            _ => Err("nothing to say".into()),
        }));
        let (events, hears) = mpsc::unbounded_channel();
        let frame = pages.update_in(cx, |_, window, cx| {
            let host = host(web_view);
            cx.new(|cx| makes(PageFrame::over(host, hears, "".into(), 300., window, cx)))
        });
        Self {
            frame,
            calls,
            events,
            news,
            height,
        }
    }

    pub(super) fn say(&self, news: impl IntoIterator<Item = Value>, cx: &mut VisualTestContext) {
        self.news.borrow_mut().extend(news);
        // The page is listened to from when it comes.
        let _ = self.events.send(HostEvent::Committed);
        cx.run_until_parked();
    }

    /// The page is `height` tall now.
    pub(super) fn measure(&self, height: f32, cx: &mut VisualTestContext) {
        self.height.set(height);
        let measured = json!({ "height": height, "width": f32::from(PAGE.width) });
        self.say([json!({ "height": measured })], cx);
    }

    fn settle(&self, cx: &mut VisualTestContext) {
        self.say([json!("settled")], cx);
    }

    /// How many pictures of it were taken since the last look.
    fn stills(&self) -> usize {
        let calls = self.calls.take();
        calls
            .iter()
            .filter(|call| call.starts_with("still"))
            .count()
    }
}

/// A window that shows the pages `shown`, and the painter that pictures them.
fn painted<'a>(
    shown: &[&'static str],
    cx: &'a mut TestAppContext,
) -> (Entity<Pages>, Page, &'a mut VisualTestContext) {
    let (pages, cx) = window(shown, cx);
    let page = Page::new(&pages, PageFrame::paints, cx);
    pages.update(cx, |pages, cx| {
        let told = cx.subscribe(
            &page.frame,
            |pages: &mut Pages, _, event: &FrameEvent, cx| pages.painted(event, cx),
        );
        pages.painter = Some(Painter {
            frame: page.frame.clone(),
            _told: told,
            // The fake has no profile and drives every page in the test.
            reusable: true,
            page: None,
        });
        cx.set_global(Paints);
        cx.notify();
    });
    cx.run_until_parked();
    (pages, page, cx)
}

fn painting(pages: &Entity<Pages>, cx: &mut VisualTestContext) -> Option<String> {
    pages.read_with(cx, |pages, _| pages.painting().map(|page| page.to_string()))
}

#[gpui_kit::test]
fn a_page_is_pictured_again_once_its_scripts_have_drawn_it(cx: &mut TestAppContext) {
    // Only the last is in view.
    let (pages, page, cx) = painted(&["one", "two", "three"], cx);
    assert_eq!(painting(&pages, cx).as_deref(), Some("three"));
    page.measure(500., cx);
    // A diagram's source, which shows at once while its library comes.
    assert_eq!(pages_with(&pages, has_picture, cx), ["three"]);
    assert_eq!(page.stills(), 1);
    assert_eq!(painting(&pages, cx).as_deref(), Some("three"));
    // The diagram, which is taller, and what changes in it at one height.
    page.measure(600., cx);
    assert_eq!(page.stills(), 1);
    let height = pages.read_with(cx, |pages, _| pages.height("three", 0.));
    assert_eq!(height, 600.);
    page.settle(cx);
    assert_eq!(page.stills(), 1);
    // Only then does the painter go on to a page out of view.
    assert_eq!(painting(&pages, cx).as_deref(), Some("two"));
}

#[gpui_kit::test]
fn a_page_in_view_does_not_wait_for_another_to_settle(cx: &mut TestAppContext) {
    let (pages, page, cx) = painted(&["one", "two"], cx);
    assert_eq!(painting(&pages, cx).as_deref(), Some("two"));
    page.measure(200., cx);
    // It shows its picture, so the other gets its own before either settles.
    assert_eq!(painting(&pages, cx).as_deref(), Some("one"));
    page.measure(200., cx);
    assert_eq!(pages_with(&pages, has_picture, cx), ["one", "two"]);
    // Then each is waited for, and the first is loaded again.
    assert_eq!(painting(&pages, cx).as_deref(), Some("one"));
    page.settle(cx);
    assert_eq!(painting(&pages, cx).as_deref(), Some("two"));
    page.measure(200., cx);
    page.settle(cx);
    assert_eq!(painting(&pages, cx), None);
    assert_eq!(pages_with(&pages, has_picture, cx), ["one", "two"]);
}

#[gpui_kit::test]
fn a_page_that_does_not_settle_in_time_gets_a_web_view(cx: &mut TestAppContext) {
    let (pages, page, cx) = painted(&["one"], cx);
    page.measure(120., cx);
    assert_eq!(pages_with(&pages, has_picture, cx), ["one"]);
    cx.executor()
        .advance_clock(PAINTS + Duration::from_millis(1));
    cx.run_until_parked();
    // Its picture shows it half drawn.
    assert!(pages_with(&pages, has_picture, cx).is_empty());
    assert_eq!(pages_with(&pages, has_web_view, cx), ["one"]);
    assert_eq!(painting(&pages, cx), None);
}

/// The page `one` in a web view of its own, `picture` in its place until then.
fn opened(picture: bool, cx: &mut TestAppContext) -> (Entity<Pages>, Page, &mut VisualTestContext) {
    let (pages, cx) = window(&["one"], cx);
    let page = reach(&pages, picture, cx);
    (pages, page, cx)
}

pub(super) fn reach(pages: &Entity<Pages>, picture: bool, cx: &mut VisualTestContext) -> Page {
    let before = cx.update(|_, cx| Picture::test(pixels(2, 2), PAGE, cx));
    let page = Page::new(
        pages,
        |frame| match picture {
            true => frame.stands_in(before),
            false => frame,
        },
        cx,
    );
    pages.update(cx, |pages, cx| {
        pages.frames.push(Live {
            page: "one".into(),
            frame: page.frame.clone(),
            _told: Subscription::new(|| {}),
            left: None,
            picturing: false,
            leaving: None,
        });
        cx.notify();
    });
    cx.run_until_parked();
    page
}

fn is_shown(page: &Page, cx: &mut VisualTestContext) -> bool {
    page.frame.read_with(cx, |frame, _| frame.is_shown())
}

#[gpui_kit::test]
fn a_page_reached_for_does_not_go_back_to_how_it_was_before_its_scripts(cx: &mut TestAppContext) {
    let (_, page, cx) = opened(true, cx);
    // The diagram's source, where the picture has the diagram.
    page.measure(120., cx);
    assert!(!is_shown(&page, cx));
    let height = page.frame.read_with(cx, |frame, _| frame.page_height());
    assert_eq!(height, 300.);
    // As tall as in the picture, it is drawn again.
    page.measure(300., cx);
    assert!(is_shown(&page, cx));
}

#[gpui_kit::test]
fn a_page_that_settles_at_another_height_than_its_picture_shows(cx: &mut TestAppContext) {
    let (_, page, cx) = opened(true, cx);
    page.measure(120., cx);
    assert!(!is_shown(&page, cx));
    page.settle(cx);
    assert!(is_shown(&page, cx));
    let height = page.frame.read_with(cx, |frame, _| frame.page_height());
    assert_eq!(height, 120.);
}

#[gpui_kit::test]
fn a_page_without_a_picture_shows_as_soon_as_it_is_measured(cx: &mut TestAppContext) {
    let (_, page, cx) = opened(false, cx);
    page.measure(120., cx);
    assert!(is_shown(&page, cx));
}

#[gpui_kit::test]
fn a_page_the_reader_left_is_pictured_only_once_it_has_settled(cx: &mut TestAppContext) {
    let (pages, page, cx) = opened(false, cx);
    page.measure(300., cx);
    page.stills();
    let leave = |cx: &mut VisualTestContext| {
        pages.update_in(cx, |pages, window, cx| {
            pages.frames[0].left = Instant::now().checked_sub(2 * LEAVES);
            pages.leave_pages(window, cx);
        });
        cx.run_until_parked();
        pages.read_with(cx, |pages, _| pages.frames[0].picturing)
    };
    assert!(!leave(cx));
    assert_eq!(page.stills(), 0);
    page.settle(cx);
    page.stills();
    assert!(leave(cx));
    assert_eq!(page.stills(), 1);
}
