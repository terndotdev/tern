//! Which threads of a coordinator open in the app, and which of them tell the
//! user of what they ask.

use std::time::Duration;

use gpui_kit::{Entity, TestAppContext, VisualTestContext};
use jiff::Timestamp;
use tern_backend::{Backend, CoordinationEvent, Event};
use tern_connections::servers::ServerKey;
use tern_core::Shell;
use tern_notifications::mode::NotificationMode;
use tern_notifications_view::{testing, toast};
use tern_protocol::coordination::{
    CoordinationAsk, CoordinationAskKind, CoordinationGraph, CoordinationItem, CoordinationOrigin,
    CoordinationStatus,
};
use tern_protocol::ids::{RuntimeRequestId, ThreadId};
use tern_protocol::workflow::WorkflowThread;
use tern_scheduled::testing::{coordination_config, coordination_thread};
use tern_scheduled_view::workflows::Host as _;
use tern_sidebar_view::footer::Shown;

use crate::prefs;
use crate::workspace::Workspace;
use crate::workspace::test_support::{
    self, SERVER, fake_server, open_window, thread, turn_workflows,
};
use crate::workspace::workflows::WorkspaceHost;

const OTHER: &str = "wss://other.invalid";

fn run(test: &str) {
    test_support::run_in_scratch(&format!("{}::{test}", module_path!()));
}

/// The thread `a` with `b`, which it launched, and with a task it gave to
/// `given`, which gave a part of it to `part`. That one `asks` for so much.
fn graph(asks: usize) -> CoordinationGraph {
    let now = Timestamp::now();
    let thread = |id, by| coordination_thread(id, by, CoordinationStatus::Running, 5, now);
    let mut given = thread("given", Some("a"));
    given.origin = Some(CoordinationOrigin::Delegated);
    let mut part = thread("part", Some("given"));
    part.origin = Some(CoordinationOrigin::Delegated);
    part.asks = (0..asks)
        .map(|at| CoordinationAsk {
            id: RuntimeRequestId(format!("ask-{at}")),
            kind: CoordinationAskKind::Question,
            text: None,
            choices: Vec::new(),
            asked_at: now.to_string(),
        })
        .collect();
    CoordinationGraph {
        coordinator_id: ThreadId("a".into()),
        threads: vec![thread("a", None), thread("b", Some("a")), given, part],
        older: 0,
    }
}

fn receive(
    workspace: &Entity<Workspace>,
    server: &str,
    item: CoordinationItem,
    cx: &mut VisualTestContext,
) {
    let said = Event::Coordination(CoordinationEvent::Item(item));
    workspace.update(cx, |this, cx| {
        this.receive(&ServerKey(server.into()), said, cx);
    });
    draw(cx);
}

/// Has the server at `server` say that it has [`graph`].
fn coordinate(workspace: &Entity<Workspace>, server: &str, cx: &mut VisualTestContext) {
    let config = Event::Config(coordination_config(true));
    workspace.update(cx, |this, cx| {
        this.receive(&ServerKey(server.into()), config, cx);
    });
    let snapshot = CoordinationItem::Snapshot {
        sequence: 1,
        graphs: vec![graph(0)],
    };
    receive(workspace, server, snapshot, cx);
}

/// Opens the window with the user in it, who is told in it alone, not aloud.
fn open_notifying_window(cx: &mut TestAppContext) -> (Entity<Workspace>, &mut VisualTestContext) {
    // The toasts take their place in a window as it opens.
    cx.update(|cx| {
        gpui_kit::init(cx);
        toast::install(|_, _| {}, cx);
    });
    let (workspace, cx) = open_window(cx);
    cx.update(|window, cx| {
        window.activate_window();
        toast::set_main_window(window.window_handle(), cx);
        prefs::set_notification_mode(NotificationMode::Off, cx);
        prefs::set_in_app_notifications(true, cx);
    });
    (workspace, cx)
}

/// Has the server at `server` say that `part` asks for so much now.
fn ask(workspace: &Entity<Workspace>, server: &str, asks: usize, cx: &mut VisualTestContext) {
    let graph = Box::new(graph(asks));
    let changed = CoordinationItem::GraphUpdated { sequence: 2, graph };
    receive(workspace, server, changed, cx);
}

/// Draws once what shows and leaves has done so.
fn draw(cx: &mut VisualTestContext) {
    for _ in 0..3 {
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }
}

fn titled(this: &Workspace) -> (Option<&str>, Option<&str>) {
    let title = this.opened_subagent_title.as_ref();
    let parent = this.panel.opened_from.as_ref();
    (title.map(|title| &**title), parent.map(ThreadId::as_str))
}

#[test]
fn every_thread_of_a_coordinator_opens_from_the_page() {
    run("page_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn page_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    coordinate(&workspace, SERVER, cx);
    let host = WorkspaceHost(workspace.downgrade());
    let open = |id: &str, cx: &mut VisualTestContext| {
        cx.update(|window, cx| {
            workspace.update(cx, |this, cx| this.open_workflows(window, cx));
            host.open_graph(ThreadId("a".into()), cx);
            let coordination = host.coordination(cx).unwrap();
            assert!(coordination.open_graph().is_some());
            let thread = WorkflowThread {
                thread_id: ThreadId(id.into()),
                environment_id: None,
            };
            host.open_thread(thread, window, cx);
        });
        // The page lets go of what was open on it.
        workspace.read_with(cx, |this, _| {
            assert_eq!(this.shown(), Shown::Thread);
            let server = this.servers.active().unwrap();
            assert!(server.coordination.open_graph().is_none());
        });
    };

    open("b", cx);
    workspace.read_with(cx, |this, _| {
        assert_eq!(this.selected, Some(ThreadId("b".into())));
        assert_eq!(titled(this), (None, None));
        assert!(this.error.is_none());
    });
    // The thread lists leave these out. They go with the nearest thread above
    // them that is there.
    open("part", cx);
    workspace.read_with(cx, |this, _| {
        assert_eq!(this.selected, Some(ThreadId("part".into())));
        assert_eq!(titled(this), (Some("part"), Some("a")));
        assert!(this.error.is_none());
    });
    // One that nobody has says so.
    cx.update(|window, cx| {
        let thread = WorkflowThread {
            thread_id: ThreadId("gone".into()),
            environment_id: None,
        };
        host.open_thread(thread, window, cx);
    });
    workspace.read_with(cx, |this, _| assert!(this.error.is_some()));
}

#[test]
fn what_a_worker_asks_shows_until_it_is_answered_and_opens_it() {
    run("asks_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn asks_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_notifying_window(cx);
    workspace.update(cx, |this, cx| {
        let (backend, _) = Backend::record_requests();
        let shell = Shell {
            threads: vec![thread("a"), thread("b")],
            synchronized: true,
            ..Shell::default()
        };
        let other = fake_server(backend, shell, cx);
        this.servers.insert(ServerKey(OTHER.into()), other);
    });
    coordinate(&workspace, OTHER, cx);
    let key = "wss://other.invalid#part";
    let shows =
        |cx: &mut VisualTestContext| cx.debug_bounds("toast-wss://other.invalid#part").is_some();
    assert!(!shows(cx));
    ask(&workspace, OTHER, 1, cx);
    assert!(shows(cx));
    // Another machine answers it.
    ask(&workspace, OTHER, 0, cx);
    assert!(!shows(cx));

    ask(&workspace, OTHER, 2, cx);
    assert!(shows(cx));
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            // The settings make way for it.
            this.open_settings(window, cx);
            assert!(!this.open_notified("wss://other.invalid#gone", cx));
            this.open_toast(key, window, cx);
        });
    });
    draw(cx);
    workspace.read_with(cx, |this, _| {
        assert!(this.servers.is_active(&ServerKey(OTHER.into())));
        assert!(this.settings.is_none());
        assert_eq!(this.selected, Some(ThreadId("part".into())));
        assert_eq!(titled(this), (Some("part"), Some("a")));
    });
    // The user sees what the alert was about.
    assert!(!shows(cx));
}

#[test]
fn an_open_coordinator_shows_what_its_workers_ask_without_an_alert() {
    run("open_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn open_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_notifying_window(cx);
    coordinate(&workspace, SERVER, cx);
    let toast: &'static str = format!("toast-{SERVER}#part").leak();
    let shows = |cx: &mut VisualTestContext| cx.debug_bounds(toast).is_some();
    let host = WorkspaceHost(workspace.downgrade());
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| this.open_workflows(window, cx));
        host.open_graph(ThreadId("a".into()), cx);
    });
    ask(&workspace, SERVER, 1, cx);
    assert!(!shows(cx));
    // In the list alone it says nothing of what the worker asks for.
    cx.update(|_, cx| host.open_run(None, cx));
    ask(&workspace, SERVER, 2, cx);
    assert!(shows(cx));
}

#[test]
fn what_a_worker_asked_counts_until_its_coordinator_shows() {
    run("counted_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn counted_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_notifying_window(cx);
    coordinate(&workspace, SERVER, cx);
    cx.update(|_, cx| {
        turn_workflows(true, &workspace, cx);
        testing::accept_all(cx);
        prefs::set_notification_mode(NotificationMode::Notifications, cx);
    });
    let unseen = |cx: &mut VisualTestContext| cx.update(|_, cx| testing::unseen(cx));
    cx.deactivate_window();
    ask(&workspace, SERVER, 1, cx);
    assert_eq!(unseen(cx), 1);

    // No thread list has the worker, and the page with the coordinators does.
    cx.update(|window, cx| {
        window.activate_window();
        workspace.update(cx, |this, cx| this.open_workflows(window, cx));
    });
    draw(cx);
    assert_eq!(unseen(cx), 1);
    let host = WorkspaceHost(workspace.downgrade());
    cx.update(|_, cx| host.open_graph(ThreadId("a".into()), cx));
    draw(cx);
    assert_eq!(unseen(cx), 0);
}
