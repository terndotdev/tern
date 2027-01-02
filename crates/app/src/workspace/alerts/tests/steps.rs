//! Which requests of the agents that work on a run's steps show in the app, and
//! what a click on one opens.

use gpui_kit::App;
use gpui_kit::test::TestWindowExt as _;
use serde_json::json;
use tern_protocol::ids::WorkflowRunId;
use tern_protocol::server::ServerSettings;
use tern_protocol::shell::ThreadShell;
use tern_protocol::workflow::WorkflowRunStatus;
use tern_scheduled::testing::{step_thread, subagent_thread};

use super::*;
use crate::workspace::{FromApp, hears};

/// The alert of the thread that a step of `run-2` works in.
const STEP: &str = "wss://other.invalid#step";

fn run(test: &str) {
    test_support::run_in_scratch(&format!("{}::{test}", module_path!()));
}

/// The thread of a step of `run-2`, which is at work. Its agent asks for
/// `request`, by its id and kind.
fn step(request: Option<(&str, &str)>) -> ThreadShell {
    let mut thread = step_thread("step", "run-2", "first-answer", 5, Timestamp::now());
    let request = request
        .map(|(id, kind)| json!({"id": id, "kind": kind, "createdAt": "2026-12-01T12:00:00Z"}));
    thread.pending_runtime_request = serde_json::from_value(json!(request)).unwrap();
    thread
}

/// Has the second server send `thread` as its change number `sequence`.
fn send(
    workspace: &Entity<Workspace>,
    sequence: u64,
    thread: ThreadShell,
    cx: &mut VisualTestContext,
) {
    let item = ShellStreamItem::ThreadUpdated {
        sequence,
        location: ThreadLocation::Active,
        thread: Box::new(thread),
    };
    receive_shell(workspace, item, cx);
}

fn receive_shell(workspace: &Entity<Workspace>, item: ShellStreamItem, cx: &mut VisualTestContext) {
    workspace.update(cx, |this, cx| {
        this.receive(&ServerKey(OTHER.into()), Event::Shell(item), cx);
    });
    draw(cx);
}

/// As [`open_beside_runs`], with a step of one of the runs at work.
fn open_beside_step(cx: &mut TestAppContext) -> (Entity<Workspace>, &mut VisualTestContext) {
    let (workspace, cx) = open_beside_runs(cx);
    send(&workspace, 1, step(None), cx);
    receive_shell(&workspace, ShellStreamItem::Synchronized, cx);
    (workspace, cx)
}

fn shows(cx: &mut VisualTestContext) -> bool {
    cx.debug_bounds("toast-wss://other.invalid#step").is_some()
}

/// Has tern count `key` on its icon, as once the desktop took its banner.
fn deliver(key: &str, cx: &mut VisualTestContext) {
    cx.update(|_, cx| notify::delivered(key, cx));
}

fn unseen(key: &str, cx: &mut VisualTestContext) -> bool {
    cx.update(|_, cx| notify::unseen(key, cx))
}

#[test]
fn what_a_steps_agent_asks_shows_until_it_is_answered_anywhere() {
    run("asks_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn asks_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_beside_step(cx);
    assert!(!shows(cx));
    send(&workspace, 2, step(Some(("one", "command"))), cx);
    assert!(shows(cx));
    deliver(STEP, cx);
    // Another machine answers it.
    send(&workspace, 3, step(None), cx);
    assert!(!shows(cx));
    assert!(!unseen(STEP, cx));

    // The run ends while its agent still asks.
    send(&workspace, 4, step(Some(("two", "user_input"))), cx);
    assert!(shows(cx));
    let mut runs = workflow_runs(Timestamp::now());
    runs.revision += 1;
    let run = runs.runs.iter_mut();
    let run = run.filter(|run| run.run_id == WorkflowRunId("run-2".into()));
    run.for_each(|run| run.status = WorkflowRunStatus::Cancelled);
    receive(&workspace, runs, cx);
    assert!(!shows(cx));
}

#[test]
fn what_an_agent_asked_before_tern_saw_the_server_is_not_news() {
    run("before_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn before_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_beside_runs(cx);
    // The runs were there first.
    send(&workspace, 1, step(Some(("one", "command"))), cx);
    receive_shell(&workspace, ShellStreamItem::Synchronized, cx);
    assert!(!shows(cx));

    let status = |status, cx: &mut VisualTestContext| {
        workspace.update(cx, |this, cx| {
            this.receive(&ServerKey(OTHER.into()), Event::Status(status), cx);
        });
        draw(cx);
    };
    status(ConnectionStatus::Disconnected("gone".into()), cx);
    status(ConnectionStatus::Connected, cx);
    send(&workspace, 2, step(Some(("one", "command"))), cx);
    assert!(!shows(cx));
    // The agent asked again while the connection was lost.
    send(&workspace, 3, step(Some(("two", "command"))), cx);
    assert!(shows(cx));
    status(ConnectionStatus::Disconnected("gone".into()), cx);
    assert!(!shows(cx));
    status(ConnectionStatus::Connected, cx);
    send(&workspace, 4, step(Some(("two", "command"))), cx);
    assert!(!shows(cx), "it told of that one");
}

#[test]
fn what_is_open_on_another_server_at_the_address_is_not_news() {
    run("replaced_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn replaced_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_beside_step(cx);
    let away = |request| {
        let mut thread = step(Some((request, "command")));
        thread.workflow_run.as_mut().unwrap().environment_id = "away".into();
        thread
    };
    let config = json!({
        "providers": [],
        "environment": {"environmentId": "away", "capabilities": {"workflows": true}},
    });
    let config = Event::Config(serde_json::from_value(config).unwrap());
    workspace.update(cx, |this, cx| {
        let other = ServerKey(OTHER.into());
        let lost = ConnectionStatus::Disconnected("gone".into());
        this.receive(&other, Event::Status(lost), cx);
        this.receive(&other, Event::Status(ConnectionStatus::Connected), cx);
        this.receive(&other, config, cx);
    });
    // Its runs come before its threads, whose place the old ones still have.
    receive(&workspace, workflow_runs(Timestamp::now()), cx);
    send(&workspace, 2, away("one"), cx);
    receive_shell(&workspace, ShellStreamItem::Synchronized, cx);
    assert!(!shows(cx));
    send(&workspace, 3, away("two"), cx);
    assert!(shows(cx));
}

#[test]
fn a_muted_run_and_a_subagent_of_its_step_tell_nothing() {
    run("quiet_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn quiet_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_beside_step(cx);
    let subagent = subagent_thread("subagent", &step(Some(("one", "command"))));
    send(&workspace, 2, subagent, cx);
    let toast = "toast-wss://other.invalid#subagent";
    assert!(cx.debug_bounds(toast).is_none());

    let mute = |cx: &mut VisualTestContext| {
        workspace.update(cx, |this, cx| {
            this.switch_server(ServerKey(OTHER.into()), |_, _| {}, cx);
            this.toggle_run_mute(&WorkflowRunId("run-2".into()), cx);
        });
        draw(cx);
    };
    send(&workspace, 3, step(Some(("one", "command"))), cx);
    assert!(shows(cx));
    deliver(STEP, cx);
    mute(cx);
    assert!(!shows(cx));
    assert!(!unseen(STEP, cx));
    send(&workspace, 4, step(Some(("two", "command"))), cx);
    assert!(!shows(cx));

    // What came while it was muted is not told of afterwards.
    mute(cx);
    assert!(!shows(cx));
    send(&workspace, 5, step(Some(("three", "command"))), cx);
    assert!(shows(cx));
}

#[test]
fn a_step_and_a_run_tell_apart_of_what_each_needs() {
    run("both_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn both_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_beside_step(cx);
    send(&workspace, 2, step(Some(("one", "command"))), cx);
    // The run is at work, so it tells nothing of its own beside the one alert.
    let alerts = cx.update(|window, _| window.find_all("open").len());
    assert_eq!(alerts, 1);
    receive(&workspace, asked(1), cx);
    assert!(super::shows(cx));
    assert!(shows(cx));

    deliver(STEP, cx);
    deliver(ASKED, cx);
    // Only the thread shows what its agent asks, not the run on its page.
    workspace.update(cx, |this, cx| assert!(this.open_notified(ASKED, cx)));
    draw(cx);
    assert!(!unseen(ASKED, cx));
    assert!(unseen(STEP, cx));
    assert!(shows(cx));
}

/// Has what comes from outside of every view reach the window, as `main` does.
fn hear_from_outside(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        crate::hear_outside(hears(workspace, window.window_handle()), cx);
        let open = |key: &str, cx: &mut App| crate::tell(FromApp::Toast(key.to_owned()), cx);
        toast::install(open, cx);
        toast::set_main_window(window.window_handle(), cx);
    });
}

#[test]
fn the_button_of_the_alert_opens_the_steps_thread() {
    run("button_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn button_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_beside_step(cx);
    hear_from_outside(&workspace, cx);
    send(&workspace, 2, step(Some(("one", "command"))), cx);
    deliver(STEP, cx);
    cx.update(|window, cx| {
        assert_eq!(window.find("open").label(), Some("Open thread"));
        window.click("open", cx);
    });
    draw(cx);
    workspace.read_with(cx, |this, _| {
        assert!(this.servers().is_active(&ServerKey(OTHER.into())));
        assert_eq!(this.shown(), Shown::Thread);
        assert_eq!(this.state.selected(), Some(&ThreadId("step".into())));
        assert!(this.state.failure().is_none());
    });
    // The user sees what the alert was about, and what comes next there.
    assert!(!shows(cx));
    assert!(!unseen(STEP, cx));
    send(&workspace, 3, step(Some(("two", "command"))), cx);
    assert!(!shows(cx));
}

#[test]
fn the_list_of_the_workflows_stays_beside_a_step_opened_from_an_alert() {
    run("list_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn list_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_beside_step(cx);
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            this.switch_server(ServerKey(OTHER.into()), |_, _| {}, cx);
            let settings = ServerSettings {
                workflows_enabled: true,
                ..ServerSettings::default()
            };
            this.receive(&ServerKey(OTHER.into()), Event::Settings(settings), cx);
            this.open_workflows(window, cx);
            assert!(this.state.lists_workflows());
        });
    });
    send(&workspace, 2, step(Some(("one", "command"))), cx);
    assert!(shows(cx));
    workspace.update(cx, |this, cx| {
        assert!(this.open_notified(STEP, cx));
        assert_eq!(this.shown(), Shown::Thread);
        assert!(this.state.lists_workflows());
    });
}

#[test]
fn what_comes_from_outside_of_every_view_reaches_the_window() {
    run("outside_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn outside_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_beside_step(cx);
    let shown = |cx: &mut VisualTestContext| {
        draw(cx);
        workspace.read_with(cx, |this, _| {
            (this.shown(), this.state.selected().map(|id| id.0.clone()))
        })
    };
    let on = |shown, thread: &str| (shown, Some(thread.to_owned()));
    // Nothing hears it before there is the window.
    cx.update(|_, cx| {
        crate::tell(FromApp::OpenSettings, cx);
        crate::tell(FromApp::Toast(STEP.to_owned()), cx);
    });
    assert_eq!(shown(cx), on(Shown::Thread, "a"));

    hear_from_outside(&workspace, cx);
    cx.update(|_, cx| crate::tell(FromApp::OpenSettings, cx));
    assert_eq!(shown(cx), on(Shown::Settings, "a"));
    // What it is about is gone, so the user stays where they are.
    let gone = STEP.replace("step", "gone");
    cx.update(|_, cx| crate::tell(FromApp::Toast(gone), cx));
    assert_eq!(shown(cx).0, Shown::Settings);
    cx.update(|_, cx| crate::tell(FromApp::Toast(STEP.to_owned()), cx));
    assert_eq!(shown(cx), on(Shown::Thread, "step"));
    cx.update(|_, cx| crate::tell(FromApp::OpenScheduledTasks { new: false }, cx));
    assert_eq!(shown(cx).0, Shown::Settings);
}
