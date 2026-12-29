//! What a tab does with the windows its page opens, over fake web views: which
//! windows an engine asks for is in `tests/mac_web_view.rs`.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

// Not all of `super`, whose `gpui_kit::*` has a `test` of its own.
use gpui_kit::{
    AppContext as _, Bounds, Context, Entity, IntoElement, ParentElement as _, Render, Styled as _,
    TestAppContext, VisualTestContext, Window, div, point, px, size,
};
use tern_preview::address::Target;
use tern_preview::host::{HostEvent, HostEvents, Navigation};
use tern_preview::opening::NewWindow;
use tern_preview::testing::{Calls, FakeWebView};
use tern_ui::look;
use tokio::sync::mpsc::unbounded_channel;

use super::{EMPTY, LEAST, SIZE, place_on};
use crate::host::{Host, Opened};
use crate::panel::{PreviewPanel, PreviewPanelEvent, idle};

const APP: &str = "https://app.example/";
const SIGN_IN: &str = "https://accounts.example/login?next=1";

fn at(url: &str, loading: bool) -> HostEvent {
    HostEvent::Navigation(Navigation {
        url: Some(url.into()),
        loading,
        ..Navigation::default()
    })
}

/// Reports a page at `url` as an engine does while it comes.
fn arrive(events: &HostEvents, url: &str) {
    for event in [at(url, true), HostEvent::Committed, at(url, false)] {
        events.send(event).unwrap();
    }
}

/// A tab with a page, and what its web view reports.
struct Tab {
    panel: Option<Entity<PreviewPanel>>,
    events: HostEvents,
    said: Rc<RefCell<Vec<PreviewPanelEvent>>>,
}

/// Holds the tab, so a test can close it.
struct Holder(Option<Entity<PreviewPanel>>);

impl Render for Holder {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().children(self.0.clone())
    }
}

impl Tab {
    fn panel(&self) -> &Entity<PreviewPanel> {
        self.panel.as_ref().unwrap()
    }

    fn numbers(&self, cx: &VisualTestContext) -> Vec<u64> {
        self.panel().read_with(cx, |panel, _| {
            panel.popups().map(|(number, _)| number).collect()
        })
    }
}

fn tab(cx: &mut TestAppContext) -> (Tab, Entity<Holder>, &mut VisualTestContext) {
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        cx.set_global(tern_ui::text::SystemLocale(tern_l10n::Locale::English));
        cx.set_global(tern_ui::text::ChosenLocale(None));
    });
    let (events, receiver) = unbounded_channel();
    events.send(HostEvent::Ready).unwrap();
    let (holder, cx) = cx.add_window_view(|window, cx| {
        tern_ui::theme::install(cx);
        let (view, _) = FakeWebView::new();
        let panel =
            cx.new(|cx| PreviewPanel::with_view(Box::new(view), None, receiver, window, cx));
        Holder(Some(panel))
    });
    let panel = holder.read_with(cx, |holder, _| holder.0.clone().unwrap());
    panel.update_in(cx, |panel, window, cx| {
        panel.set_shown(true, cx);
        panel.open(Target::Web(APP.into()), window, cx);
    });
    arrive(&events, APP);
    let said = Rc::<RefCell<Vec<PreviewPanelEvent>>>::default();
    let heard = said.clone();
    cx.update(|_, cx| {
        cx.subscribe(&panel, move |_, event, _| {
            heard.borrow_mut().push(event.clone())
        })
        .detach();
    });
    cx.run_until_parked();
    let panel = Some(panel);
    (
        Tab {
            panel,
            events,
            said,
        },
        holder,
        cx,
    )
}

/// A window the tab's page opened: what its web view reports, and its calls,
/// which the web view holds as long as it is there.
struct Asked {
    events: HostEvents,
    calls: Calls,
}

impl Asked {
    fn lives(&self) -> bool {
        Rc::strong_count(&self.calls) > 1
    }
}

/// Opens a window whose page says `written` when it is asked whether its opener
/// wrote in it.
fn open(tab: &Tab, written: &'static str, cx: &mut VisualTestContext) -> Asked {
    let (mut view, calls) = FakeWebView::new();
    view.page = Some(Box::new(move |_, _| Ok(written.into())));
    let (events, receiver) = unbounded_channel();
    events.send(HostEvent::Ready).unwrap();
    let opened = Opened::new(receiver, true, |_, _| Some(Host::over(Box::new(view))));
    let window = NewWindow::new((Some(480.), Some(600.)), opened);
    tab.events.send(HostEvent::Opened(Rc::new(window))).unwrap();
    cx.run_until_parked();
    Asked { events, calls }
}

fn wait(cx: &mut VisualTestContext, time: Duration) {
    cx.executor().advance_clock(time);
    cx.run_until_parked();
}

#[gpui_kit::test]
fn closing_the_tab_closes_its_windows(cx: &mut TestAppContext) {
    let (mut tab, holder, cx) = tab(cx);
    let (one, two) = (open(&tab, "", cx), open(&tab, "", cx));
    assert_eq!(tab.numbers(cx), [1, 2]);
    assert_eq!(cx.windows().len(), 3);
    assert!(one.lives() && two.lives());

    tab.panel = None;
    holder.update(cx, |holder, cx| {
        holder.0 = None;
        cx.notify();
    });
    cx.run_until_parked();
    assert!(!one.lives() && !two.lives());
    wait(cx, Duration::from_secs(1));
    assert_eq!(cx.windows().len(), 1);
}

#[gpui_kit::test]
fn a_page_closes_its_own_window_and_never_the_tab(cx: &mut TestAppContext) {
    let (tab, _, cx) = tab(cx);
    let (one, two) = (open(&tab, "", cx), open(&tab, "", cx));
    arrive(&one.events, SIGN_IN);
    one.events.send(HostEvent::Closed).unwrap();
    cx.run_until_parked();
    assert!(!one.lives() && two.lives());
    assert_eq!(tab.numbers(cx), [2]);
    wait(cx, Duration::from_secs(1));
    assert_eq!(cx.windows().len(), 2);

    tab.said.borrow_mut().clear();
    tab.events.send(HostEvent::Closed).unwrap();
    cx.run_until_parked();
    assert!(tab.said.borrow().is_empty());
}

#[gpui_kit::test]
fn a_window_that_never_answers_leaves_its_page_usable(cx: &mut TestAppContext) {
    let (tab, _, cx) = tab(cx);
    let window = open(&tab, "", cx);
    arrive(&window.events, SIGN_IN);
    // A tab that hides for long gives its page up, but not one that waits for
    // its window: the page that came back would not hear it.
    tab.panel()
        .update(cx, |panel, cx| panel.set_shown(false, cx));
    wait(cx, idle::IDLE * 5);
    assert!(window.lives());

    tab.panel().update_in(cx, |panel, window, cx| {
        assert!(panel.events.is_some(), "the page is still there");
        panel.set_shown(true, cx);
        panel.open(Target::Web("https://app.example/other".into()), window, cx);
        assert!(panel.session.borrow().failure().is_none());
    });
    // The window outlives the page that opened it, as in a browser.
    arrive(&tab.events, "https://app.example/other");
    cx.run_until_parked();
    assert!(window.lives());

    tab.panel()
        .update(cx, |panel, cx| assert!(panel.close_popup(1, cx)));
    assert!(!window.lives());
    tab.panel()
        .update(cx, |panel, cx| assert!(!panel.close_popup(1, cx)));
}

#[gpui_kit::test]
fn an_empty_window_closes_when_nothing_follows(cx: &mut TestAppContext) {
    let (tab, _, cx) = tab(cx);
    let empty = open(&tab, "false", cx);
    let written = open(&tab, "true", cx);
    let led_on = open(&tab, "false", cx);
    wait(cx, EMPTY / 2);
    assert!(empty.lives(), "a sign-in may still ask where to go");
    arrive(&led_on.events, SIGN_IN);
    wait(cx, EMPTY);
    assert!(!empty.lives());
    assert!(written.lives() && led_on.lives());
    assert_eq!(tab.numbers(cx), [2, 3]);
}

#[gpui_kit::test]
fn a_window_says_whose_page_it_shows(cx: &mut TestAppContext) {
    let (tab, _, cx) = tab(cx);
    let window = open(&tab, "", cx);
    let popup = tab.panel().read_with(cx, |panel, _| {
        panel.popups().map(|(_, popup)| popup.clone()).next()
    });
    let popup = popup.unwrap();
    let shown = |cx: &VisualTestContext| {
        popup.read_with(cx, |popup, _| {
            popup.session.borrow().shown_address().to_owned()
        })
    };
    arrive(&window.events, SIGN_IN);
    cx.run_until_parked();
    assert_eq!(shown(cx), SIGN_IN);
    // The page asks for a site that does not answer, and stays.
    let bank = "https://bank.example/";
    window.events.send(at(bank, true)).unwrap();
    cx.run_until_parked();
    assert_eq!(shown(cx), SIGN_IN);
    let failed = HostEvent::Failed {
        url: bank.into(),
        failure: tern_preview::failure::Failure::Refused,
    };
    window.events.send(failed).unwrap();
    cx.run_until_parked();
    assert_eq!(shown(cx), bank);
}

#[gpui_kit::test]
fn a_link_opens_behind_when_the_click_or_an_agent_says_so(cx: &mut TestAppContext) {
    let (tab, _, cx) = tab(cx);
    let link = |background| HostEvent::NewTab {
        url: SIGN_IN.into(),
        background,
    };
    let told = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        let said = std::mem::take(&mut *tab.said.borrow_mut());
        said.into_iter()
            .filter_map(|event| match event {
                PreviewPanelEvent::NewTab { target, background } => {
                    assert_eq!(target, Target::Web(SIGN_IN.into()));
                    Some(background)
                }
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    for background in [false, true] {
        tab.events.send(link(background)).unwrap();
    }
    assert_eq!(told(cx), [false, true]);

    let _in_use = tab
        .panel()
        .update_in(cx, |panel, window, cx| panel.agent_use(window, cx));
    tab.events.send(link(false)).unwrap();
    assert_eq!(told(cx), [true]);
}

#[test]
fn a_window_opens_over_tern_and_on_the_screen() {
    let bounds =
        |x, y, width, height| Bounds::new(point(px(x), px(y)), size(px(width), px(height)));
    let bar = look::PANEL_HEADER_HEIGHT;
    let screen = Some(bounds(0., 0., 1600., 1000.));
    let over = bounds(200., 100., 1200., 800.);
    let asked = (Some(480.), Some(600.));
    assert_eq!(
        place_on(asked, over, screen),
        bounds(560., 200. - bar / 2., 480., 600. + bar)
    );
    // Nothing asked for, or nothing a person could use.
    let usual = size(px(SIZE.0), px(SIZE.1 + bar));
    assert_eq!(place_on((None, None), over, screen).size, usual);
    assert_eq!(place_on((Some(0.), None), over, screen).size, usual);
    let tiny = place_on((Some(1.), Some(1.)), over, screen).size;
    assert_eq!(tiny, size(px(LEAST.0), px(LEAST.1 + bar)));
    // Larger than the screen, or tern is half off it.
    let screen = bounds(0., 0., 1600., 1000.);
    let large = place_on((Some(9000.), Some(9000.)), over, Some(screen));
    assert_eq!(large, screen);
    let edge = place_on(asked, bounds(1500., 900., 1200., 800.), Some(screen));
    assert_eq!(edge.right(), screen.right());
    assert_eq!(edge.bottom(), screen.bottom());
}
