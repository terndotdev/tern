//! Which alerts of workflow runs show in the app, what a click on one opens,
//! and when a thread that waited on background work tells that it is done.

use std::time::Duration;

use gpui_kit::{Entity, TestAppContext, VisualTestContext};
use jiff::Timestamp;
use serde_json::json;
use tern_backend::{Backend, ConnectionStatus, Event, WorkflowEvent};
use tern_connections::servers::ServerKey;
use tern_core::Shell;
use tern_notifications::mode::NotificationMode;
use tern_notifications::present::DismissToasts;
use tern_notifications_view::{mutes, notify, toast};
use tern_protocol::ids::{ThreadId, WorkflowQuestionId};
use tern_protocol::shell::{ShellStreamItem, ShellThreadStatus, ThreadLocation};
use tern_protocol::workflow::WorkflowRunsSnapshot;
use tern_scheduled::testing::workflow_runs;
use tern_scheduled::workflows::Filter;
use tern_sidebar_view::footer::Shown;

use crate::prefs;
use crate::state::Input;
use crate::workspace::Workspace;
use crate::workspace::events::Incoming;
use crate::workspace::test_support::{
    self, SERVER, follow_channel, open_window, receive_workflows, thread,
};

mod steps;
mod together;

const OTHER: &str = "wss://other.invalid";
/// The alert about a question of `run-1`, asked once the app runs.
const ASKED: &str = "wss://other.invalid#workflow#run-1#question:question-2";
const ASKED_TOAST: &str = "toast-wss://other.invalid#workflow#run-1#question:question-2";

fn run(test: &str) {
    test_support::run_in_scratch(&format!("{}::{test}", module_path!()));
}

/// A window on a thread of its first server, beside a second one with the
/// workflow runs.
fn open_beside_runs(cx: &mut TestAppContext) -> (Entity<Workspace>, &mut VisualTestContext) {
    // The toasts take their place in a window as it opens.
    cx.update(|cx| {
        gpui_kit::init(cx);
        toast::install(|_, _| {}, cx);
    });
    let (workspace, cx) = open_window(cx);
    cx.update(|window, cx| {
        // The user is in tern.
        window.activate_window();
        toast::set_main_window(window.window_handle(), cx);
        // In the window alone, not aloud.
        prefs::set_notification_mode(NotificationMode::Off, cx);
        prefs::set_in_app_notifications(true, cx);
        workspace.update(cx, |this, cx| {
            let (backend, _) = Backend::record_requests();
            this.add_server(&ServerKey(OTHER.into()), backend, Shell::default(), cx);
            receive_workflows(this, &ServerKey(OTHER.into()), cx);
            this.select(Some(ThreadId("a".into())), cx);
        });
    });
    draw(cx);
    (workspace, cx)
}

/// The second server's runs once one of them asks another question.
fn asked(revision: u64) -> WorkflowRunsSnapshot {
    let mut runs = workflow_runs(Timestamp::now());
    runs.revision += revision;
    let mut question = runs.questions[0].clone();
    question.question_id = WorkflowQuestionId("question-2".into());
    runs.questions.push(question);
    runs
}

fn receive(workspace: &Entity<Workspace>, runs: WorkflowRunsSnapshot, cx: &mut VisualTestContext) {
    let runs = Event::Workflows(WorkflowEvent::Runs(Box::new(runs)));
    workspace.update(cx, |this, cx| {
        this.receive(&ServerKey(OTHER.into()), runs, cx);
    });
    draw(cx);
}

/// Draws once what shows and leaves has done so.
fn draw(cx: &mut VisualTestContext) {
    for _ in 0..3 {
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }
}

fn shows(cx: &mut VisualTestContext) -> bool {
    cx.debug_bounds(ASKED_TOAST).is_some()
}

#[test]
fn a_question_shows_until_it_is_answered_anywhere() {
    run("answered_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn answered_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_beside_runs(cx);
    assert!(!shows(cx), "what was open before is not news");
    receive(&workspace, asked(1), cx);
    assert!(shows(cx));
    // Another machine answers it.
    let mut runs = asked(2);
    runs.questions.pop();
    receive(&workspace, runs, cx);
    assert!(!shows(cx));
}

#[test]
fn a_muted_run_tells_nothing_and_still_needs_the_user() {
    run("muted_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn muted_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_beside_runs(cx);
    let run = format!("{OTHER}#workflow#run-1");
    cx.update(|_, cx| mutes::toggle(run.clone(), cx));
    receive(&workspace, asked(1), cx);
    assert!(!shows(cx));
    let needs = workspace.read_with(cx, |this, _| {
        let server = this.servers().get(&ServerKey(OTHER.into())).unwrap();
        let listed = server.workflows().list(Filter::NeedsYou);
        listed.iter().any(|row| row.run.run_id.as_str() == "run-1")
    });
    assert!(needs, "the list still says so");

    // What came while it was muted is not told of afterwards.
    cx.update(|_, cx| mutes::toggle(run, cx));
    receive(&workspace, asked(2), cx);
    assert!(!shows(cx));
}

#[test]
fn a_click_opens_the_run_on_its_server() {
    run("click_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn click_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_beside_runs(cx);
    receive(&workspace, asked(1), cx);
    assert!(shows(cx));
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            // The settings make way for it.
            this.open_settings(window, cx);
            assert!(!this.open_notified(&ASKED.replace("run-1", "run-9"), cx));
            this.open_toast(ASKED, window, cx);
        });
    });
    draw(cx);
    workspace.read_with(cx, |this, _| {
        assert!(this.servers().is_active(&ServerKey(OTHER.into())));
        assert_eq!(this.shown(), Shown::Workflows);
        let run = this.state.workflows().unwrap().open_run().unwrap();
        assert_eq!(run.id().as_str(), "run-1");
    });
    let page = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| {
            let page = workspace.read(cx).stage.pages.workflows().unwrap().clone();
            gpui_kit::Focusable::focus_handle(page.read(cx), cx).contains_focused(window, cx)
        })
    };
    assert!(page(cx), "the keys go to the page");
    // The user sees what the alert was about.
    assert!(!shows(cx));

    // What else the run that shows comes to ask, they see there.
    let mut runs = asked(2);
    let mut question = runs.questions[0].clone();
    question.question_id = WorkflowQuestionId("question-3".into());
    runs.questions.push(question);
    receive(&workspace, runs, cx);
    let third = "toast-wss://other.invalid#workflow#run-1#question:question-3";
    assert!(cx.debug_bounds(third).is_none());
}

/// The shell's change to thread `b`, whose run is at `status` and left `tasks`.
fn thread_at(
    sequence: u64,
    status: ShellThreadStatus,
    tasks: serde_json::Value,
) -> ShellStreamItem {
    let mut thread = thread("b");
    thread.status = status;
    thread.latest_run_completed_at =
        (status == ShellThreadStatus::Completed).then(|| "2026-12-01T12:05:00Z".into());
    thread.pending_background_tasks = serde_json::from_value(tasks).unwrap();
    ShellStreamItem::ThreadUpdated {
        sequence,
        location: ThreadLocation::Active,
        thread: Box::new(thread),
    }
}

/// Has the first server send thread `b`, whose run is at `status` and left
/// `tasks`.
fn send_thread(
    workspace: &Entity<Workspace>,
    sequence: u64,
    status: ShellThreadStatus,
    tasks: serde_json::Value,
    cx: &mut VisualTestContext,
) {
    let item = thread_at(sequence, status, tasks);
    workspace.update(cx, |this, cx| {
        this.receive(&ServerKey(SERVER.into()), Event::Shell(item), cx);
    });
    draw(cx);
}

#[test]
fn a_thread_that_ends_and_starts_again_within_one_batch_tells_once() {
    run("batch_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn batch_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_beside_runs(cx);
    let server = follow_channel(&workspace, cx);
    let told = |cx: &mut VisualTestContext| cx.debug_bounds("toast-wss://fake.invalid#b").is_some();
    let mut sequence = 0;
    let mut send = |statuses: &[ShellThreadStatus], cx: &mut VisualTestContext| {
        for &status in statuses {
            sequence += 1;
            let event = Event::Shell(thread_at(sequence, status, json!([])));
            assert!(server.send(Incoming::Backend(Box::new(event))).is_ok());
        }
        draw(cx);
    };
    send(&[ShellThreadStatus::Running], cx);
    assert!(!told(cx));
    send(
        &[ShellThreadStatus::Completed, ShellThreadStatus::Running],
        cx,
    );
    assert!(told(cx), "its end is not lost, though it works again");
    cx.update(|_, cx| toast::forget(DismissToasts::All, cx));
    draw(cx);
    assert!(!told(cx));
    send(&[ShellThreadStatus::Running], cx);
    assert!(!told(cx), "it was told of already");
}

// The user saw the thread end. Asked once the next one is open, the window would
// take it for one that ended behind their back.
#[test]
fn a_thread_that_ends_on_screen_as_the_next_one_opens_tells_nothing() {
    run("next_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn next_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_beside_runs(cx);
    let told = |toast, cx: &mut VisualTestContext| cx.debug_bounds(toast).is_some();
    let send = |statuses: [ShellThreadStatus; 2], started: Option<&str>, cx: &mut _| {
        workspace.update(cx, |this: &mut Workspace, cx| {
            let mut shell = this.shell().clone();
            for (thread, status) in shell.threads.iter_mut().zip(statuses) {
                thread.status = status;
                thread.latest_run_completed_at =
                    (status == ShellThreadStatus::Completed).then(|| "2026-12-01T12:05:00Z".into());
            }
            shell.threads.extend(started.map(thread));
            let rows = Event::Shell(test_support::snapshot(shell));
            this.receive(&ServerKey(SERVER.into()), rows, cx);
        });
        draw(cx);
    };
    send([ShellThreadStatus::Running; 2], None, cx);
    workspace.update(cx, |this, cx| {
        assert_eq!(this.state.selected(), Some(&ThreadId("a".into())));
        this.take(Input::Starting(ThreadId("c".into())), cx);
    });
    send([ShellThreadStatus::Completed; 2], Some("c"), cx);
    workspace.read_with(cx, |this, _| {
        assert_eq!(this.state.selected(), Some(&ThreadId("c".into())));
    });
    assert!(!told("toast-wss://fake.invalid#a", cx));
    assert!(
        told("toast-wss://fake.invalid#b", cx),
        "nobody saw this one end"
    );
}

#[test]
fn a_thread_that_waited_tells_a_moment_after_its_work_ends() {
    run("waited_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn waited_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_beside_runs(cx);
    let told = |cx: &mut VisualTestContext| cx.debug_bounds("toast-wss://fake.invalid#b").is_some();
    let watch = json!([{
        "taskId": "pull-request-watch:github.com/o/r#1", "kind": "monitor", "awaited": true,
    }]);
    send_thread(&workspace, 1, ShellThreadStatus::Running, json!([]), cx);
    send_thread(&workspace, 2, ShellThreadStatus::Completed, watch, cx);
    draw(cx);
    assert!(!told(cx), "it waits");
    // The watch ends, and the connection with it before the moment is over.
    send_thread(&workspace, 3, ShellThreadStatus::Completed, json!([]), cx);
    assert!(!told(cx), "the watch may have woken the agent");
    let status = |status, cx: &mut VisualTestContext| {
        workspace.update(cx, |this, cx| {
            this.receive(&ServerKey(SERVER.into()), Event::Status(status), cx);
        });
        draw(cx);
        draw(cx);
    };
    status(ConnectionStatus::Disconnected("gone".into()), cx);
    assert!(!told(cx), "a run may have started unseen");
    status(ConnectionStatus::Connected, cx);
    assert!(!told(cx), "the server has not said how the thread is");
    // Nothing else changes once it did.
    send_thread(&workspace, 4, ShellThreadStatus::Completed, json!([]), cx);
    assert!(!told(cx));
    draw(cx);
    assert!(told(cx));
}

#[test]
fn activation_and_clicks_consume_only_the_alerts_the_user_opens() {
    run("visits_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn visits_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_beside_runs(cx);
    const A: &str = "wss://fake.invalid#a";
    const B: &str = "wss://fake.invalid#b";
    const ELSEWHERE: &str = "wss://other.invalid#b";
    const OTHER_NEED: &str = "wss://other.invalid#workflow#run-1#question:another";
    const OTHER_RUN: &str = "wss://other.invalid#workflow#run-10#question:another";
    let unseen = |key, cx: &mut VisualTestContext| {
        // The sidebar shows it by the state, which hears of each.
        let marks = workspace.read_with(cx, |this, _| this.state.unseen_alerts().contains(key));
        assert_eq!(marks, cx.update(|_, cx| notify::unseen(key, cx)), "{key}");
        marks
    };
    cx.deactivate_window();
    draw(cx);
    cx.update(|_, cx| {
        for key in [A, B, ELSEWHERE, ASKED, OTHER_NEED, OTHER_RUN] {
            notify::delivered(key, cx);
        }
    });
    draw(cx);
    assert!(unseen(A, cx), "the inactive selection isn't seen");
    cx.update(|window, _| window.activate_window());
    draw(cx);
    assert!(!unseen(A, cx));
    assert!(unseen(B, cx));
    assert!(unseen(ASKED, cx));

    workspace.update(cx, |this, cx| {
        assert!(
            !this.open_notified(ELSEWHERE, cx),
            "the thread isn't listed"
        );
        this.select(Some(ThreadId("b".into())), cx);
    });
    draw(cx);
    assert!(!unseen(B, cx));
    assert!(unseen(ELSEWHERE, cx), "a rejected click retains its badge");

    cx.deactivate_window();
    draw(cx);
    workspace.update(cx, |this, cx| {
        notify::delivered(A, cx);
        assert!(this.open_notified(A, cx));
    });
    draw(cx);
    assert!(!unseen(A, cx), "a click counts without window activation");
    workspace.update(cx, |this, cx| assert!(this.open_notified(ASKED, cx)));
    draw(cx);
    assert!(!unseen(ASKED, cx));
    assert!(!unseen(OTHER_NEED, cx));
    assert!(unseen(OTHER_RUN, cx));
    assert!(unseen(ELSEWHERE, cx));
}

#[test]
fn a_covered_thread_stays_unseen_until_revealed_and_disconnect_is_scoped() {
    run("covered_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn covered_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_beside_runs(cx);
    let key = format!("{SERVER}#a");
    cx.update(|window, cx| workspace.update(cx, |this, cx| this.toggle_usage(window, cx)));
    draw(cx);
    cx.deactivate_window();
    draw(cx);
    cx.update(|window, cx| {
        notify::delivered(&key, cx);
        notify::delivered(ASKED, cx);
        window.activate_window();
    });
    draw(cx);
    cx.update(|window, cx| {
        assert!(notify::unseen(&key, cx));
        workspace.update(cx, |this, cx| this.close_usage(window, cx));
    });
    draw(cx);
    workspace.update(cx, |this, cx| {
        assert!(!notify::unseen(&key, cx));
        assert!(notify::unseen(ASKED, cx));
        notify::delivered(&format!("{SERVER}#b"), cx);
        this.receive(
            &ServerKey(OTHER.into()),
            Event::Status(ConnectionStatus::Disconnected("gone".into())),
            cx,
        );
        assert!(!notify::unseen(ASKED, cx));
        assert!(notify::unseen(&format!("{SERVER}#b"), cx));
    });
}

#[test]
fn muting_removing_a_server_and_changing_mode_retire_their_alerts() {
    run("cleanup_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn cleanup_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_beside_runs(cx);
    let local = format!("{SERVER}#b");
    let other = format!("{OTHER}#b");
    workspace.update(cx, |this, cx| {
        for key in [&local[..], &other, ASKED] {
            notify::delivered(key, cx);
        }
        mutes::toggle(local.clone(), cx);
        assert!(!notify::unseen(&local, cx));
        assert!(notify::unseen(&other, cx));
        assert!(notify::unseen(ASKED, cx));

        // A run goes with all that it needs.
        let run = format!("{OTHER}#workflow#run-1");
        mutes::toggle(run.clone(), cx);
        assert!(!notify::unseen(ASKED, cx));
        assert!(notify::unseen(&other, cx));
        mutes::toggle(run, cx);
        notify::delivered(ASKED, cx);

        mutes::toggle(local.clone(), cx);
        notify::delivered(&local, cx);
        this.drop_server(&ServerKey(OTHER.into()), cx);
        assert!(!notify::unseen(&other, cx));
        assert!(!notify::unseen(ASKED, cx));
        assert!(notify::unseen(&local, cx));

        prefs::set_notification_mode(NotificationMode::Sound, cx);
        assert!(!notify::unseen(&local, cx));
    });
}
