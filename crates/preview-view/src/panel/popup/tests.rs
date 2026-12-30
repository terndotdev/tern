//! What a tab does with the windows its page opens, over fake web views: which
//! windows an engine asks for is in `tests/mac_web_view.rs`.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

// Not all of `super`, whose `gpui_kit::*` has a `test` of its own.
use gpui_kit::{
    AppContext as _, Bounds, Context, Entity, IntoElement, ParentElement as _, Pixels, Render,
    Styled as _, TestAppContext, VisualTestContext, Window, div, point, px, size,
};
use tern_preview::address::Target;
use tern_preview::host::{HostEvent, HostEvents, Navigation};
use tern_preview::opening::NewWindow;
use tern_preview::testing::{Calls, FakeWebView};
use tern_protocol::preview_automation::Action;
use tern_ui::look;
use tokio::sync::mpsc::unbounded_channel;

use super::{ABOVE, BAR, BLANK, EMPTY, LEAST, MOST, SIZE, UNDER, place_on};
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
    let tab = Tab {
        panel,
        events,
        said,
    };
    (tab, holder, cx)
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

/// An agent presses a key in the tab's page.
fn agent_presses(tab: &Tab, cx: &mut VisualTestContext) {
    let (key, modifiers) = ("Enter".into(), Vec::new());
    let press = Action::Press { key, modifiers };
    let deadline = Instant::now() + Duration::from_secs(5);
    let acted = tab
        .panel()
        .update(cx, |panel, cx| panel.agent_act(press, deadline, cx));
    acted.detach();
    cx.run_until_parked();
}

fn wait(cx: &mut VisualTestContext, time: Duration) {
    cx.executor().advance_clock(time);
    cx.run_until_parked();
}

#[gpui_kit::test]
fn the_window_and_its_tab_share_the_same_private_session(cx: &mut TestAppContext) {
    use tern_preview::profiles::Profile;
    let (tab, _, cx) = tab(cx);
    tab.panel().update(cx, |panel, _| {
        panel.life = crate::profiles::Life::tab(Profile::Incognito);
    });
    let _window = open(&tab, "", cx);
    tab.panel().read_with(cx, |opener, cx| {
        let (_, popup) = opener.popups().next().unwrap();
        assert_eq!(popup.read(cx).profile(), Profile::Incognito);
        assert!(Rc::ptr_eq(&opener.life, &popup.read(cx).life));
    });
}

#[gpui_kit::test]
fn closing_the_tab_closes_its_windows(cx: &mut TestAppContext) {
    let (mut tab, holder, cx) = tab(cx);
    let (one, two) = (open(&tab, "", cx), open(&tab, "", cx));
    assert_eq!((tab.numbers(cx).len(), cx.windows().len()), (2, 3));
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
    // An engine may report the empty page as one that came.
    arrive(&empty.events, BLANK);
    wait(cx, EMPTY / 2);
    assert!(empty.lives(), "a sign-in may still ask where to go");
    arrive(&led_on.events, SIGN_IN);
    wait(cx, EMPTY);
    assert!(!empty.lives());
    assert!(written.lives() && led_on.lives());
    assert_eq!(tab.numbers(cx), [2, 3]);
}

#[gpui_kit::test]
fn what_an_agent_opens_leaves_the_user_where_they_are(cx: &mut TestAppContext) {
    let (tab, _, cx) = tab(cx);
    let told = |background, cx: &mut VisualTestContext| {
        let url = SIGN_IN.into();
        tab.said.borrow_mut().clear();
        let asked = HostEvent::NewTab { url, background };
        tab.events.send(asked).unwrap();
        cx.run_until_parked();
        match &tab.said.borrow()[..] {
            [PreviewPanelEvent::NewTab { background, .. }] => *background,
            said => panic!("{said:?}"),
        }
    };
    assert!(!told(false, cx) && told(true, cx));
    assert!(focuses(&tab, cx), "a person types in the window next");

    // The page may ask its server first, after the agent heard back.
    agent_presses(&tab, cx);
    wait(cx, Duration::from_secs(1));
    assert!(told(false, cx) && !focuses(&tab, cx));
    wait(cx, Duration::from_secs(10));
    assert!(!told(false, cx), "the user pressed this one");
    tab.panel()
        .update(cx, |panel, cx| panel.set_shown(false, cx));
    assert!(!focuses(&tab, cx), "the user looks at something else");
}

/// Opens a window, and says whether its page got the keys.
fn focuses(tab: &Tab, cx: &mut VisualTestContext) -> bool {
    let window = open(tab, "true", cx);
    let focused = window.calls.borrow().iter().any(|call| call == "focus");
    let number = tab.numbers(cx)[0];
    tab.panel()
        .update(cx, |panel, cx| assert!(panel.close_popup(number, cx)));
    focused
}

#[gpui_kit::test]
fn a_page_cannot_cover_the_screen_with_windows(cx: &mut TestAppContext) {
    let (tab, _, cx) = tab(cx);
    let windows: Vec<_> = (0..=MOST).map(|_| open(&tab, "", cx)).collect();
    assert_eq!(tab.numbers(cx).len(), MOST);
    assert!(!windows[MOST].lives());
    tab.panel()
        .read_with(cx, |panel, _| assert!(panel.address_error.is_some()));
    tab.panel()
        .update(cx, |panel, cx| assert!(panel.close_popup(1, cx)));
    assert!(open(&tab, "", cx).lives());
}

fn bounds(x: f32, y: f32, width: f32, height: f32) -> Bounds<Pixels> {
    Bounds::new(point(px(x), px(y)), size(px(width), px(height)))
}

#[test]
fn a_window_opens_over_tern_and_on_the_screen() {
    let bar = look::PANEL_HEADER_HEIGHT;
    let screen = Some(bounds(0., 0., 1600., 1000.));
    let over = bounds(200., 100., 1200., 800.);
    let asked = (Some(480.), Some(600.));
    let place = |asked, over| place_on(asked, over, screen, None);
    assert_eq!(
        place(asked, over),
        bounds(560., 200. - (bar + BAR) / 2. + ABOVE, 480., 600. + bar)
    );
    // Nothing asked for, or nothing a person could use.
    for (asked, (width, height)) in [
        ((None, None), SIZE),
        ((Some(0.), None), SIZE),
        ((Some(1.), Some(1.)), LEAST),
    ] {
        let given = place(asked, over).size;
        assert_eq!(given, size(px(width), px(height + bar)));
    }
    // Larger than the screen, or tern is half off it.
    let (top, bottom) = (ABOVE, 1000. - BAR + ABOVE);
    let large = place((Some(9000.), Some(9000.)), over);
    assert_eq!(large, bounds(0., top, 1600., bottom - top));
    let edge = place(asked, bounds(1500., 900., 1200., 800.));
    assert_eq!(edge.bottom_right(), point(px(1600.), px(bottom)));
}

#[test]
fn windows_leave_each_other_in_sight_until_the_screen_ends() {
    // Four sign-ins once lay on each other to the pixel, so closing one seemed
    // to do nothing.
    let screen = Some(bounds(0., 0., 1600., 1000.));
    let over = bounds(200., 100., 1200., 800.);
    let next = |last| place_on((None, None), over, screen, last);
    let middle = next(None).origin;
    let step = point(px(BAR), px(BAR));
    // Past an edge it starts again.
    let mut at = middle;
    let mut windows = 1;
    while next(Some(at)).origin != middle {
        assert_eq!(next(Some(at)).origin, at + step);
        at += step;
        windows += 1;
    }
    let past = at + step + next(None).size.into();
    assert!(windows > 2 && past.y > px(1000. - BAR + ABOVE));
    // The person moved the last one half off the screen.
    assert_eq!(next(Some(point(px(-300.), px(200.)))).origin, middle);
}

#[gpui_kit::test]
fn a_window_that_closed_leaves_its_place_to_the_next(cx: &mut TestAppContext) {
    let (tab, _, cx) = tab(cx);
    let at = |tab: &Tab, cx: &mut VisualTestContext| {
        let last = tab
            .panel()
            .read_with(cx, |panel, _| panel.popup_windows().last().unwrap());
        last.update(cx, |_, window, _| window.bounds().origin)
            .unwrap()
    };
    let _one = open(&tab, "", cx);
    let first = at(&tab, cx);
    for number in 2..5 {
        let _next = open(&tab, "", cx);
        assert_eq!(at(&tab, cx), first + point(px(BAR), px(BAR - UNDER)));
        tab.panel()
            .update(cx, |panel, cx| panel.close_popup(number, cx));
    }
}
