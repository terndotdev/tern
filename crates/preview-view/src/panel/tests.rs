use std::future::Future as _;
use std::pin::pin;
use std::task::{Context as PollContext, Poll, Waker};
use std::time::{Duration, Instant};

use gpui_kit::TestAppContext;
use tern_preview::address::Target;
use tern_preview::host::HostEvent;
use tern_preview::testing::FakeWebView;
use tern_protocol::preview_automation::Readiness;

use super::PreviewPanel;

fn init(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        cx.set_global(tern_ui::text::SystemLocale(tern_l10n::Locale::English));
        cx.set_global(tern_ui::text::ChosenLocale(None));
    });
}

fn target() -> Target {
    Target::Web("http://localhost:1/".into())
}

#[gpui_kit::test]
fn opening_an_address_and_closing_find_return_focus_to_a_child_view(cx: &mut TestAppContext) {
    init(cx);
    let (view, calls) = FakeWebView::new();
    let (_sender, receiver) = tokio::sync::mpsc::unbounded_channel();
    let (panel, cx) = cx.add_window_view(|window, cx| {
        tern_ui::theme::install(cx);
        PreviewPanel::with_view(Box::new(view), None, receiver, window, cx)
    });

    cx.update(|window, cx| {
        panel.update(cx, |panel, cx| {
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
    });
}

#[gpui_kit::test]
fn navigation_without_a_load_wait_distinguishes_startup_from_a_missing_engine(
    cx: &mut TestAppContext,
) {
    init(cx);
    for unavailable in [
        None,
        Some(HostEvent::WebView2Missing),
        Some(HostEvent::Unavailable),
    ] {
        let (view, calls) = FakeWebView::new();
        let (sender, receiver) = tokio::sync::mpsc::unbounded_channel();
        let text = crate::text::text(tern_l10n::Locale::English);
        let expected = match &unavailable {
            Some(HostEvent::WebView2Missing) => Err(text.webview2_missing.to_owned()),
            Some(_) => Err(text.unavailable_hint.to_owned()),
            None => Ok(()),
        };
        if let Some(event) = unavailable {
            sender.send(event).unwrap();
        }
        let (panel, cx) = cx.add_window_view(|window, cx| {
            tern_ui::theme::install(cx);
            PreviewPanel::with_view(Box::new(view), None, receiver, window, cx)
        });
        cx.update(|window, cx| {
            panel.update(cx, |panel, cx| {
                let task = panel.agent_navigate(
                    target(),
                    Readiness::None,
                    Instant::now() + Duration::from_secs(1),
                    window,
                    cx,
                );
                assert_eq!(
                    pin!(task).poll(&mut PollContext::from_waker(Waker::noop())),
                    Poll::Ready(expected.clone())
                );
                assert!(calls.borrow().iter().all(|call| !call.starts_with("load ")));
                assert_eq!(panel.session.borrow().is_blank(), expected.is_err());
                if expected.is_ok() {
                    panel.receive(HostEvent::Ready, window, cx);
                    assert!(
                        calls
                            .borrow()
                            .iter()
                            .any(|call| call == "load http://localhost:1/")
                    );
                }
            });
        });
    }
}
