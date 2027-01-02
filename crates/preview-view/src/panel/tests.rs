use std::future::Future as _;
use std::pin::pin;
use std::task::{Context as PollContext, Poll, Waker};
use std::time::{Duration, Instant};

use gpui_kit::{AppContext as _, Entity, TestAppContext, VisualTestContext};
use tern_preview::address::Target;
use tern_preview::host::HostEvent;
use tern_preview::reopen::Reopen;
use tern_preview::testing::{Calls, FakeWebView, Heard, asks_for_files};
use tern_protocol::preview_automation::{ColorScheme, Readiness, Viewport};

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
    let (mut view, calls) = FakeWebView::new();
    view.page = Some(Box::new(|_, _| Ok("[0,0]".into())));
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

/// How long a test waits for what must come, which only stops one that hangs.
pub(super) const PATIENCE: Duration = Duration::from_secs(60);
/// How long a hidden tab keeps its page until the user sets another time.
pub(super) const IDLE: Duration = Duration::from_secs(60);

/// A deadline no agent's action meets. It only stops one that hangs.
pub(super) fn deadline() -> Instant {
    Instant::now() + PATIENCE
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
            let deadline = deadline();
            for (address, until) in [(None, Readiness::Load), (Some(target()), Readiness::None)] {
                let task = panel.agent_navigate(address, until, deadline, window, cx);
                assert_eq!(
                    pin!(task).poll(&mut PollContext::from_waker(Waker::noop())),
                    Poll::Ready(Err(reason.to_owned()))
                );
            }
            for task in [
                panel.agent_resize(
                    Viewport::Freeform {
                        width: 640,
                        height: 480,
                    },
                    deadline,
                    cx,
                ),
                panel.agent_set_color_scheme(ColorScheme::Dark, deadline, cx),
            ] {
                assert_eq!(
                    pin!(task).poll(&mut PollContext::from_waker(Waker::noop())),
                    Poll::Ready(Err(reason.to_owned()))
                );
            }
            assert_eq!(panel.state().viewport, Viewport::Fill);
            assert_eq!(panel.state().color_scheme, ColorScheme::System);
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
            let deadline = deadline();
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
            let deadline = deadline();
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

#[gpui_kit::test]
fn a_signed_pages_relative_link_or_anchor_keeps_its_browser(cx: &mut TestAppContext) {
    init(cx);
    let (panel, calls, cx) = fixture(cx, Some(HostEvent::Ready));
    let site = "https://example.invalid/api/assets/fixture/";
    let original = format!("{site}index.html");
    panel.update_in(cx, |panel, window, cx| {
        panel.set_served("index.html", &original, None);
        panel.open(Target::Web(original), window, cx);
    });
    for page in ["index.html#part", "other.html"] {
        panel.update_in(cx, |panel, window, cx| {
            panel.receive(
                HostEvent::Navigation(tern_preview::host::Navigation {
                    url: Some(format!("{site}{page}")),
                    ..Default::default()
                }),
                window,
                cx,
            );
        });
        cx.run_until_parked();
        cx.executor().advance_clock(IDLE);
        cx.run_until_parked();
        assert_eq!(std::rc::Rc::strong_count(&calls), 2);
    }
}

#[gpui_kit::test]
fn only_the_user_picks_the_files_a_page_asks_for(cx: &mut TestAppContext) {
    init(cx);
    let (panel, calls, cx) = fixture(cx, Some(HostEvent::Ready));
    let heard = Heard::default();
    let script = panel.update_in(cx, |panel, window, cx| {
        panel.open(target(), window, cx);
        panel.receive(HostEvent::Files(asks_for_files(&heard)), window, cx);
        // An agent goes on in the tab, and has nothing there to answer.
        assert_eq!(panel.state().dialog, None);
        assert!(!panel.answer_dialog(true, Some("/etc/passwd".into()), cx));
        let deadline = deadline();
        panel.agent_evaluate("1".into(), false, deadline, cx)
    });
    cx.run_until_parked();
    let mut poll = PollContext::from_waker(Waker::noop());
    assert!(pin!(script).poll(&mut poll).is_ready());

    // The tab keeps its page behind the others while the system's panel shows.
    cx.executor().advance_clock(IDLE * 2);
    cx.run_until_parked();
    assert_eq!(std::rc::Rc::strong_count(&calls), 2);
    assert!(heard.borrow().is_empty());

    let picked = vec![std::path::PathBuf::from("/a.txt")];
    cx.simulate_path_prompt_response(|asked| {
        assert!(asked.files && asked.multiple && !asked.directories);
        Some(picked.clone())
    });
    cx.run_until_parked();
    assert_eq!(heard.take(), [picked]);
    cx.executor().advance_clock(IDLE);
    cx.run_until_parked();
    assert_eq!(std::rc::Rc::strong_count(&calls), 1);
}

#[gpui_kit::test]
fn covering_the_selected_page_does_not_start_its_idle_period(cx: &mut TestAppContext) {
    init(cx);
    let (panel, calls, cx) = fixture(cx, Some(HostEvent::Ready));
    panel.update_in(cx, |panel, window, cx| {
        panel.open(target(), window, cx);
        panel.set_shown(true, cx);
        panel.set_visibility(true, true, cx);
        assert!(!panel.shown);
    });
    cx.run_until_parked();
    cx.executor().advance_clock(IDLE * 2);
    cx.run_until_parked();
    assert_eq!(std::rc::Rc::strong_count(&calls), 2);
    panel.update_in(cx, |panel, _, cx| panel.set_shown(false, cx));
    cx.run_until_parked();
    cx.executor().advance_clock(IDLE);
    cx.run_until_parked();
    assert_eq!(std::rc::Rc::strong_count(&calls), 1);
}

#[gpui_kit::test]
fn hidden_tab_waits_for_every_agent_and_a_full_idle_period(cx: &mut TestAppContext) {
    init(cx);
    let (panel, calls, cx) = fixture(cx, Some(HostEvent::Ready));
    let idle = IDLE;
    let (one, two) = panel.update_in(cx, |panel, window, cx| {
        panel.open(target(), window, cx);
        panel.set_shown(true, cx);
        let one = panel.agent_use(window, cx);
        panel.set_shown(false, cx);
        (one, panel.agent_use(window, cx))
    });
    drop(two);
    cx.run_until_parked();
    cx.executor().advance_clock(idle * 2);
    cx.run_until_parked();
    assert_eq!(std::rc::Rc::strong_count(&calls), 2);
    drop(one);
    cx.run_until_parked();
    cx.executor().advance_clock(idle / 2);
    cx.run_until_parked();
    assert_eq!(std::rc::Rc::strong_count(&calls), 2);
    panel.update_in(cx, |panel, _, cx| panel.set_shown(true, cx));
    cx.executor().advance_clock(idle * 2);
    cx.run_until_parked();
    assert_eq!(std::rc::Rc::strong_count(&calls), 2);
    panel.update_in(cx, |panel, _, cx| panel.set_shown(false, cx));
    cx.run_until_parked();
    cx.executor().advance_clock(idle);
    cx.run_until_parked();
    assert_eq!(std::rc::Rc::strong_count(&calls), 1);
    panel.update_in(cx, |panel, _, _| {
        assert!(panel.events.is_none());
        assert_eq!(panel.reopens(&target()), Some(Reopen::Load));
    });
}

/// After how many minutes a tab that does not show is unloaded, `None` for never.
fn unload_after(minutes: Option<u32>, cx: &mut VisualTestContext) {
    cx.update(|_, cx| {
        cx.set_global(crate::prefs::Prefs {
            unload_after_minutes: minutes,
            save_unload_after: |_, _| {},
        })
    });
    cx.run_until_parked();
}

/// Each step sets a time, or leaves it, and waits. The tab then has its page, or not.
#[gpui_kit::test]
fn a_time_set_while_a_tab_is_hidden_counts_what_it_waited_already(cx: &mut TestAppContext) {
    init(cx);
    let minutes = |minutes: f64| Duration::from_secs_f64(minutes * 60.);
    type Step = (Option<Option<u32>>, f64, bool);
    let shorter: &[Step] = &[
        (Some(Some(30)), 10., true),
        (Some(Some(15)), 4.9, true),
        (None, 0.2, false),
    ];
    let long_over: &[Step] = &[(Some(Some(30)), 10., true), (Some(Some(1)), 0.1, false)];
    let longer: &[Step] = &[
        (Some(Some(2)), 1., true),
        (Some(Some(5)), 3.9, true),
        (None, 0.2, false),
    ];
    let off_and_on: &[Step] = &[
        (Some(None), 600., true),
        (Some(Some(700)), 99., true),
        (None, 2., false),
    ];
    for steps in [shorter, long_over, longer, off_and_on] {
        let (panel, calls, cx) = fixture(cx, Some(HostEvent::Ready));
        // Shown, so that nothing waits before the first time is set.
        panel.update_in(cx, |panel, window, cx| {
            panel.open(target(), window, cx);
            panel.set_shown(true, cx);
        });
        let (first, _, _) = steps[0];
        unload_after(first.unwrap(), cx);
        panel.update_in(cx, |panel, _, cx| panel.set_shown(false, cx));
        for &(set, wait, has_page) in steps {
            if let Some(set) = set {
                unload_after(set, cx);
            }
            cx.run_until_parked();
            cx.executor().advance_clock(minutes(wait));
            cx.run_until_parked();
            let owners = if has_page { 2 } else { 1 };
            assert_eq!(std::rc::Rc::strong_count(&calls), owners, "{set:?}, {wait}");
        }
    }
}

#[gpui_kit::test]
fn a_time_set_while_a_tab_shows_leaves_its_page(cx: &mut TestAppContext) {
    init(cx);
    let (panel, calls, cx) = fixture(cx, Some(HostEvent::Ready));
    panel.update_in(cx, |panel, window, cx| {
        panel.open(target(), window, cx);
        panel.set_shown(true, cx);
    });
    unload_after(Some(3), cx);
    cx.executor().advance_clock(IDLE * 10);
    cx.run_until_parked();
    assert_eq!(std::rc::Rc::strong_count(&calls), 2);
}

#[gpui_kit::test]
fn a_tab_that_never_showed_releases_the_view_but_keeps_its_page(cx: &mut TestAppContext) {
    init(cx);
    let (panel, calls, cx) = fixture(cx, Some(HostEvent::Ready));
    panel.update_in(cx, |panel, window, cx| {
        panel.open(target(), window, cx);
        panel.receive(
            HostEvent::Navigation(tern_preview::host::Navigation {
                url: Some(target().address()),
                title: "Fixture".into(),
                ..Default::default()
            }),
            window,
            cx,
        );
        panel.receive(HostEvent::Committed, window, cx);
    });
    cx.run_until_parked();
    cx.executor().advance_clock(IDLE);
    cx.run_until_parked();
    assert_eq!(std::rc::Rc::strong_count(&calls), 1);
    panel.update_in(cx, |panel, _, _| {
        assert_eq!(panel.state().title.as_deref(), Some("Fixture"));
        assert_eq!(panel.reopens(&target()), Some(Reopen::Show));
        assert!(!panel.state().visible);
    });
}

#[gpui_kit::test]
fn keep_edits_until_the_page_reports_a_clean_form(cx: &mut TestAppContext) {
    init(cx);
    let (mut view, calls) = FakeWebView::new();
    let mut replies = [Ok("null".into()), Err("busy".into()), Ok("[0,0]".into())].into_iter();
    view.page = Some(Box::new(move |script, world| {
        assert_eq!(world, tern_preview::automation::World::Tern);
        if script == include_str!("edits.js") {
            return Ok(String::new());
        }
        replies.next().unwrap()
    }));
    let (sender, receiver) = tokio::sync::mpsc::unbounded_channel();
    sender.send(HostEvent::Ready).unwrap();
    let (_panel, cx) = cx.add_window_view(|window, cx| {
        tern_ui::theme::install(cx);
        let mut panel = PreviewPanel::with_view(Box::new(view), None, receiver, window, cx);
        panel.open(target(), window, cx);
        panel.receive(HostEvent::Committed, window, cx);
        panel
    });
    cx.run_until_parked();
    for owners in [2, 2, 1] {
        cx.executor().advance_clock(IDLE);
        cx.run_until_parked();
        assert_eq!(std::rc::Rc::strong_count(&calls), owners);
    }
}

#[gpui_kit::test]
fn an_agent_waits_for_the_recreated_document_and_its_scroll(cx: &mut TestAppContext) {
    init(cx);
    let (mut view, _) = FakeWebView::new();
    view.page = Some(Box::new(|_, _| Ok("[0,720]".to_owned())));
    let (old, receiver) = tokio::sync::mpsc::unbounded_channel();
    old.send(HostEvent::Ready).unwrap();
    let (panel, cx) = cx.add_window_view(|window, cx| {
        tern_ui::theme::install(cx);
        let mut panel = PreviewPanel::with_view(Box::new(view), None, receiver, window, cx);
        panel.open(target(), window, cx);
        panel.receive(HostEvent::Committed, window, cx);
        panel
    });
    cx.run_until_parked();
    cx.executor().advance_clock(IDLE);
    cx.run_until_parked();
    assert!(old.is_closed());
    let scripts = Calls::default();
    let recorded = scripts.clone();
    let (mut view, calls) = FakeWebView::new();
    view.page = Some(Box::new(move |script, _| {
        recorded.borrow_mut().push(script.to_owned());
        Ok(r#"{"ok":720}"#.to_owned())
    }));
    let host = crate::host::Host {
        web_view: Box::new(view),
        page: None,
        #[cfg(any(target_os = "linux", windows))]
        raster: None,
    };
    let (events, receiver) = tokio::sync::mpsc::unbounded_channel();
    let (_guard, answer) = panel.update_in(cx, |panel, window, cx| {
        panel.attach(host, receiver, true, window, cx);
        let guard = panel.agent_use(window, cx);
        let deadline = deadline();
        (
            guard,
            panel.agent_evaluate("scrollY".to_owned(), false, deadline, cx),
        )
    });
    events.send(HostEvent::Ready).unwrap();
    cx.run_until_parked();
    assert!(
        calls
            .borrow()
            .iter()
            .any(|call| call == "load http://localhost:1/")
    );
    assert!(scripts.borrow().is_empty());
    events.send(HostEvent::Committed).unwrap();
    cx.run_until_parked();
    cx.executor().advance_clock(tern_preview::automation::POLL);
    cx.run_until_parked();
    assert_eq!(
        pin!(answer).poll(&mut PollContext::from_waker(Waker::noop())),
        Poll::Ready(Ok(720.into()))
    );
    assert_eq!(scripts.borrow()[0], include_str!("edits.js"));
    assert!(scripts.borrow()[1].starts_with("scrollTo(0, 720)"));
    assert_eq!(scripts.borrow().len(), 3);
}

#[gpui_kit::test]
fn a_tab_shows_a_spinner_only_until_its_first_page_comes(cx: &mut TestAppContext) {
    init(cx);
    let (panel, _, cx) = fixture(cx, Some(HostEvent::Ready));
    let loading = HostEvent::Navigation(tern_preview::host::Navigation {
        loading: true,
        ..Default::default()
    });
    // The page that is there stays while the next one loads.
    for (event, shows) in [
        (loading.clone(), true),
        (HostEvent::Committed, false),
        (loading, false),
    ] {
        panel.update_in(cx, |panel, window, cx| {
            panel.open(target(), window, cx);
            panel.receive(event, window, cx);
        });
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_millis(200));
        cx.run_until_parked();
        assert_eq!(cx.debug_bounds("page-loading").is_some(), shows);
    }
}

#[gpui_kit::test]
fn an_appearance_request_only_reaches_a_tab_with_its_own_preference(cx: &mut TestAppContext) {
    init(cx);
    let (panel, calls, cx) = fixture(cx, Some(HostEvent::Ready));
    calls.borrow_mut().clear();
    let change = panel.update_in(cx, |panel, _, cx| {
        panel.agent_set_color_scheme(ColorScheme::Dark, deadline(), cx)
    });
    cx.run_until_parked();
    let result = pin!(change).poll(&mut PollContext::from_waker(Waker::noop()));
    panel.update_in(cx, |panel, _, _| {
        if crate::host::PAGE_APPEARANCE {
            assert_eq!(result, Poll::Ready(Ok(())));
            assert_eq!(panel.state().color_scheme, ColorScheme::Dark);
            assert!(calls.borrow().iter().any(|call| call == "dark true"));
        } else {
            assert!(
                matches!(result, Poll::Ready(Err(why)) if why.contains("shares its color scheme"))
            );
            assert_eq!(panel.state().color_scheme, ColorScheme::System);
            assert!(!calls.borrow().iter().any(|call| call.starts_with("dark ")));
        }
        assert!(!panel.state().visible);
    });
}

#[gpui_kit::test]
fn resizing_a_background_page_checks_the_document_without_selecting_it(cx: &mut TestAppContext) {
    init(cx);
    let (mut view, calls) = FakeWebView::new();
    view.page = Some(Box::new(|_, _| {
        Ok(r#"{"ok":{"width":390,"height":844,"ready":true}}"#.to_owned())
    }));
    let (events, receiver) = tokio::sync::mpsc::unbounded_channel();
    events.send(HostEvent::Ready).unwrap();
    let (panel, cx) = cx.add_window_view(|window, cx| {
        tern_ui::theme::install(cx);
        let mut panel = PreviewPanel::with_view(Box::new(view), None, receiver, window, cx);
        panel.open(target(), window, cx);
        panel
    });
    let viewport = Viewport::Freeform {
        width: 390,
        height: 844,
    };
    let resize = panel.update_in(cx, |panel, _, cx| {
        calls.borrow_mut().clear();
        panel.agent_resize(viewport.clone(), deadline(), cx)
    });
    cx.run_until_parked();
    assert_eq!(
        pin!(resize).poll(&mut PollContext::from_waker(Waker::noop())),
        Poll::Ready(Ok(()))
    );
    panel.update_in(cx, |panel, _, _| {
        assert!(!panel.state().visible);
        assert_eq!(panel.state().viewport, viewport);
        assert!(!panel.idle.selected);
    });
    let calls = calls.borrow();
    assert!(calls.iter().any(|call| call == "frame 0 0 390 844"));
    assert!(
        !calls
            .iter()
            .any(|call| call == "focus" || call == "visible true")
    );
}

#[gpui_kit::test]
fn a_rejected_resize_or_fill_never_reports_success_even_on_a_blank_tab(cx: &mut TestAppContext) {
    init(cx);
    let (mut view, calls) = FakeWebView::new();
    view.viewport_error = Some("The browser refused the change.");
    let (events, receiver) = tokio::sync::mpsc::unbounded_channel();
    events.send(HostEvent::Ready).unwrap();
    let (panel, cx) = cx.add_window_view(|window, cx| {
        tern_ui::theme::install(cx);
        PreviewPanel::with_view(Box::new(view), None, receiver, window, cx)
    });
    let phone = Viewport::Freeform {
        width: 390,
        height: 844,
    };
    for size in [phone.clone(), phone, Viewport::Fill, Viewport::Fill] {
        calls.borrow_mut().clear();
        let answer = panel.update_in(cx, |panel, _, cx| panel.agent_resize(size, deadline(), cx));
        cx.run_until_parked();
        assert_eq!(
            pin!(answer).poll(&mut PollContext::from_waker(Waker::noop())),
            Poll::Ready(Err("The browser refused the change.".to_owned()))
        );
        assert!(
            calls
                .borrow()
                .iter()
                .any(|call| call.starts_with("viewport "))
        );
    }
}

#[gpui_kit::test]
fn clearing_sites_reloads_all_live_tabs_but_clearing_cache_or_failing_does_not(
    cx: &mut TestAppContext,
) {
    use crate::data::finished;
    use crate::host::{BrowserData, ClearError};

    init(cx);
    let (first, visible, cx) = fixture(cx, Some(HostEvent::Ready));
    let (view, hidden) = FakeWebView::new();
    let (sender, receiver) = tokio::sync::mpsc::unbounded_channel();
    sender.send(HostEvent::Ready).unwrap();
    let second = cx.update(|window, cx| {
        cx.new(|cx| PreviewPanel::with_view(Box::new(view), None, receiver, window, cx))
    });
    for (panel, shown) in [(&first, true), (&second, false)] {
        panel.update_in(cx, |panel, window, cx| {
            panel.open(target(), window, cx);
            panel.set_shown(shown, cx);
        });
    }
    let reloads = |calls: &Calls| {
        calls
            .borrow()
            .iter()
            .filter(|call| *call == "reload")
            .count()
    };
    for (data, cleared, expected) in [
        (BrowserData::Cache, Ok(()), 0),
        (BrowserData::Sites, Err(ClearError::Data), 0),
        (BrowserData::Sites, Err(ClearError::Storage), 0),
        (BrowserData::Sites, Err(ClearError::Restart), 0),
        (BrowserData::Sites, Ok(()), 1),
        (BrowserData::Sites, Ok(()), 2),
    ] {
        cx.update(|_, cx| finished(tern_preview::profiles::Profile::Incognito, data, Ok(()), cx));
        cx.update(|_, cx| finished(Default::default(), data, cleared, cx));
        assert_eq!(reloads(&visible), expected);
        assert_eq!(reloads(&hidden), expected);
    }
}

#[gpui_kit::test]
fn the_profile_menu_offers_only_other_profiles_and_keeps_the_opener(cx: &mut TestAppContext) {
    use std::{cell::RefCell, rc::Rc};

    use gpui_kit::test::TestWindowExt as _;
    use tern_preview::profiles::Profile;

    use super::PreviewPanelEvent;

    init(cx);
    let (panel, _, cx) = fixture(cx, Some(HostEvent::Ready));
    panel.update_in(cx, |panel, window, cx| {
        panel.set_shown(true, cx);
        panel.open(target(), window, cx);
    });
    let picked = Rc::new(RefCell::new(None));
    let heard = picked.clone();
    cx.update(|window, cx| {
        cx.subscribe(&panel, move |_, event, _| {
            if let PreviewPanelEvent::InProfile { profile, target } = event {
                *heard.borrow_mut() = Some((*profile, target.clone()));
            }
        })
        .detach();
        window.draw(cx).clear(cx);
        window.click("preview-more", cx);
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let mut menu = window.within("popup-menu");
        for (index, label) in [
            Some("Profile: Default"),
            Some("Clear cookies"),
            Some("Clear cache"),
            None,
            Some("Open in another profile"),
        ]
        .into_iter()
        .enumerate()
        {
            assert_eq!(menu.find(index).label(), label);
        }
        assert!(menu.try_find(5usize).is_none());
        menu.click(0usize, cx);
    });
    cx.run_until_parked();
    assert!(picked.borrow().is_none());
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        window.within("popup-menu").click(4usize, cx);
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let mut other = window.within("submenu");
        assert_eq!(other.find(0usize).label(), Some("Incognito"));
        assert!(other.try_find(1usize).is_none());
        other.click(0usize, cx);
    });
    cx.run_until_parked();
    assert_eq!(*picked.borrow(), Some((Profile::Incognito, Some(target()))));
    assert_eq!(
        panel.read_with(cx, |panel, _| panel.profile()),
        Profile::Original
    );
}

mod overlay;

#[gpui_kit::test]
fn only_a_person_can_answer_and_a_timeout_does_not_remember_a_refusal(cx: &mut TestAppContext) {
    use std::cell::Cell;
    use std::rc::Rc;
    use tern_preview::access::{Access, Permission, TIMEOUT};

    init(cx);
    let (panel, _, cx) = fixture(cx, Some(HostEvent::Ready));
    let access = Access::default();
    let (events, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let replies = Rc::new(Cell::new(0));
    let ask = || {
        let replies = replies.clone();
        access.request(
            &events,
            &target().address(),
            Permission::Location,
            move |yes| {
                assert!(!yes);
                replies.set(replies.get() + 1);
            },
        );
    };
    panel.update_in(cx, |panel, window, cx| {
        panel.open(target(), window, cx);
        panel.receive(
            HostEvent::Navigation(tern_preview::host::Navigation {
                url: Some(target().address()),
                ..Default::default()
            }),
            window,
            cx,
        );
        panel.receive(HostEvent::Committed, window, cx);
        access.commit(&target().address());
        ask();
        panel.receive(rx.try_recv().unwrap(), window, cx);
        let state = panel.state();
        assert!(
            state
                .load_error
                .unwrap()
                .description
                .contains("waiting for the person")
        );
        assert_eq!(state.dialog, None);
        assert!(!panel.answer_dialog(true, None, cx));
    });
    cx.run_until_parked();
    assert_eq!(replies.get(), 0);
    cx.executor().advance_clock(TIMEOUT);
    cx.run_until_parked();
    assert_eq!(replies.get(), 1);
    panel.update_in(cx, |panel, window, cx| {
        assert!(panel.state().load_error.is_none());
        ask();
        panel.receive(rx.try_recv().unwrap(), window, cx);
        let question = panel.session.borrow().question().unwrap().clone();
        panel.decide(&question, false, cx);
        panel.decide(&question, true, cx);
        ask();
        assert!(rx.try_recv().is_err());
        assert_eq!(replies.get(), 3);
    });
}
