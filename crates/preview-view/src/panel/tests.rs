use std::future::Future as _;
use std::pin::pin;
use std::task::{Context as PollContext, Poll, Waker};
use std::time::{Duration, Instant};

use gpui_kit::{Entity, TestAppContext, VisualTestContext};
use tern_preview::address::Target;
use tern_preview::host::HostEvent;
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
fn open_and_navigation_distinguish_startup_from_a_missing_engine(cx: &mut TestAppContext) {
    init(cx);
    for unavailable in [
        None,
        Some(HostEvent::WebView2Missing),
        Some(HostEvent::Unavailable),
    ] {
        let text = crate::text::text(tern_l10n::Locale::English);
        let expected = match &unavailable {
            Some(HostEvent::WebView2Missing) => Err(text.webview2_missing.to_owned()),
            Some(_) => Err(text.unavailable_hint.to_owned()),
            None => Ok(()),
        };
        let (panel, calls, cx) = fixture(cx, unavailable);
        panel.update_in(cx, |panel, window, cx| {
            let deadline = Instant::now() + Duration::from_secs(1);
            let poll = |task: gpui_kit::Task<Result<(), String>>| {
                pin!(task).poll(&mut PollContext::from_waker(Waker::noop()))
            };
            for _ in 0..2 {
                let opened = panel.agent_navigate(None, Readiness::Load, deadline, window, cx);
                assert_eq!(poll(opened), Poll::Ready(expected.clone()));
                assert!(panel.session.borrow().is_blank());
            }
            let task = panel.agent_navigate(Some(target()), Readiness::None, deadline, window, cx);
            let loaded = || calls.borrow().iter().any(|call| call.starts_with("load "));
            let rejected = expected.is_err();
            assert_eq!(poll(task), Poll::Ready(expected));
            assert!(!loaded());
            assert_eq!(panel.session.borrow().is_blank(), rejected);
            if !rejected {
                panel.receive(HostEvent::Ready, window, cx);
                assert!(
                    calls
                        .borrow()
                        .iter()
                        .any(|call| call == "load http://localhost:1/")
                );
            }
        });
    }
}
