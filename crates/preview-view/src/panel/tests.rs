use std::future::Future as _;
use std::pin::pin;
use std::task::{Context as PollContext, Poll, Waker};
use std::time::{Duration, Instant};

use gpui_kit::{AppContext as _, Entity, TestAppContext, VisualTestContext};
use tern_preview::address::Target;
use tern_preview::host::HostEvent;
use tern_preview::reopen::Reopen;
use tern_preview::testing::{Calls, FakeWebView};
use tern_protocol::preview_automation::Readiness;

use super::PreviewPanel;

fn init(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        cx.set_global(tern_ui::text::SystemLocale(tern_l10n::Locale::English));
        cx.set_global(tern_ui::text::ChosenLocale(None));
    });
}

fn fixture(
    cx: &mut TestAppContext,
    initial: Option<HostEvent>,
) -> (Entity<PreviewPanel>, Calls, &mut VisualTestContext) {
    let (view, calls) = FakeWebView::new();
    let (sender, receiver) = tokio::sync::mpsc::unbounded_channel();
    if let Some(event) = initial {
        sender.send(event).unwrap();
    }
    let (panel, cx) = cx.add_window_view(|window, cx| {
        tern_ui::theme::install(cx);
        PreviewPanel::with_view(Box::new(view), None, receiver, window, cx)
    });
    (panel, calls, cx)
}

fn target() -> Target {
    Target::Web("http://localhost:1/".into())
}

#[gpui_kit::test]
fn opening_an_address_and_closing_find_return_focus_to_a_child_view(cx: &mut TestAppContext) {
    init(cx);
    let (panel, calls, cx) = fixture(cx, None);
    panel.update_in(cx, |panel, window, cx| {
        panel.receive(HostEvent::Ready, window, cx);
        panel.focus_address_bar(window, cx);
        calls.borrow_mut().clear();
        panel.open(target(), window, cx);
        assert!(calls.borrow().iter().any(|call| call == "focus"));

        panel.open_find(window, cx);
        calls.borrow_mut().clear();
        panel.close_find(window, cx);
        assert!(calls.borrow().iter().any(|call| call == "focus"));
    });
}

#[gpui_kit::test]
fn a_page_that_shows_takes_the_keys_and_loads_only_when_asked(cx: &mut TestAppContext) {
    init(cx);
    let (panel, calls, cx) = fixture(cx, Some(HostEvent::Ready));
    panel.update_in(cx, |panel, window, cx| {
        panel.open(target(), window, cx);
        // The user is typing another address.
        panel.focus_address_bar(window, cx);
        for (how, loads) in [(Reopen::Show, false), (Reopen::Load, true)] {
            calls.borrow_mut().clear();
            panel.show(target(), how, window, cx);
            let calls = calls.borrow();
            assert!(calls.iter().any(|call| call == "focus"), "{how:?}");
            let loaded = calls.iter().any(|call| call.starts_with("load "));
            assert_eq!(loaded, loads, "{how:?}");
        }
    });
}

#[gpui_kit::test]
fn open_and_navigation_report_an_engine_that_is_already_unavailable(cx: &mut TestAppContext) {
    init(cx);
    let text = crate::text::text(tern_l10n::Locale::English);
    for (event, reason) in [
        (HostEvent::WebView2Missing, text.webview2_missing),
        (HostEvent::Unavailable, text.unavailable_hint),
    ] {
        let (panel, calls, cx) = fixture(cx, Some(event));
        panel.update_in(cx, |panel, window, cx| {
            let deadline = Instant::now() + Duration::from_secs(1);
            for (address, until) in [(None, Readiness::Load), (Some(target()), Readiness::None)] {
                let task = panel.agent_navigate(address, until, deadline, window, cx);
                assert_eq!(
                    pin!(task).poll(&mut PollContext::from_waker(Waker::noop())),
                    Poll::Ready(Err(reason.to_owned()))
                );
            }
            assert!(panel.session.borrow().is_blank());
            assert!(!calls.borrow().iter().any(|call| call.starts_with("load ")));
        });
    }
}

#[gpui_kit::test]
fn agent_open_waits_for_the_browser_to_start_or_fail(cx: &mut TestAppContext) {
    init(cx);
    let text = crate::text::text(tern_l10n::Locale::English);
    for (event, expected) in [
        (HostEvent::Ready, Ok(())),
        (
            HostEvent::Unavailable,
            Err(text.unavailable_hint.to_owned()),
        ),
        (
            HostEvent::WebView2Missing,
            Err(text.webview2_missing.to_owned()),
        ),
    ] {
        let (panel, calls, cx) = fixture(cx, None);
        let (opened, navigated) = panel.update_in(cx, |panel, window, cx| {
            let deadline = Instant::now() + Duration::from_secs(1);
            let opened = panel.agent_navigate(None, Readiness::Load, deadline, window, cx);
            assert!(panel.session.borrow().is_blank());
            let navigated =
                panel.agent_navigate(Some(target()), Readiness::None, deadline, window, cx);
            (opened, navigated)
        });
        let (mut opened, mut navigated) = (pin!(opened), pin!(navigated));
        let mut poll = PollContext::from_waker(Waker::noop());
        cx.run_until_parked();
        assert_eq!(opened.as_mut().poll(&mut poll), Poll::Pending);
        assert_eq!(navigated.as_mut().poll(&mut poll), Poll::Pending);
        assert!(!calls.borrow().iter().any(|call| call.starts_with("load ")));

        panel.update_in(cx, |panel, window, cx| panel.receive(event, window, cx));
        cx.executor().advance_clock(tern_preview::automation::POLL);
        cx.run_until_parked();
        assert_eq!(opened.poll(&mut poll), Poll::Ready(expected.clone()));
        assert_eq!(navigated.poll(&mut poll), Poll::Ready(expected.clone()));
        assert_eq!(
            calls
                .borrow()
                .iter()
                .any(|call| call == "load http://localhost:1/"),
            expected.is_ok(),
        );
    }
}

#[gpui_kit::test]
fn agent_open_reports_a_startup_deadline_or_a_closed_tab(cx: &mut TestAppContext) {
    init(cx);
    let (panel, _, cx) = fixture(cx, None);
    let timed_out = panel.update_in(cx, |panel, window, cx| {
        panel.agent_navigate(None, Readiness::Load, Instant::now(), window, cx)
    });
    cx.run_until_parked();
    let mut poll = PollContext::from_waker(Waker::noop());
    assert_eq!(
        pin!(timed_out).poll(&mut poll),
        Poll::Ready(Err(
            "The preview browser did not finish starting in time.".into()
        ))
    );

    let (tab, closed) = panel.update_in(cx, |_, window, cx| {
        let (view, _) = FakeWebView::new();
        let (_, receiver) = tokio::sync::mpsc::unbounded_channel();
        let tab = cx.new(|cx| PreviewPanel::with_view(Box::new(view), None, receiver, window, cx));
        let closed = tab.update(cx, |panel, cx| {
            let deadline = Instant::now() + Duration::from_secs(1);
            panel.agent_navigate(None, Readiness::Load, deadline, window, cx)
        });
        (tab, closed)
    });
    cx.run_until_parked();
    drop(tab);
    cx.executor().advance_clock(tern_preview::automation::POLL);
    cx.run_until_parked();
    assert_eq!(
        pin!(closed).poll(&mut poll),
        Poll::Ready(Err("The tab was closed before this finished.".into()))
    );
}
