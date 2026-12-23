//! Which alerts of workflow runs show in the app, and what a click on one
//! opens.

use std::time::Duration;

use gpui_kit::{Entity, TestAppContext, VisualTestContext};
use jiff::Timestamp;
use tern_backend::{Backend, Event, WorkflowEvent};
use tern_connections::servers::ServerKey;
use tern_core::Shell;
use tern_notifications::mode::NotificationMode;
use tern_notifications_view::toast;
use tern_protocol::ids::{ThreadId, WorkflowQuestionId};
use tern_protocol::workflow::WorkflowRunsSnapshot;
use tern_scheduled::testing::workflow_runs;
use tern_sidebar_view::footer::Shown;

use crate::prefs;
use crate::workspace::Workspace;
use crate::workspace::test_support::{self, fake_server, open_window, receive_workflows};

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
            let other = fake_server(backend, Shell::default(), cx);
            this.servers.insert(ServerKey(OTHER.into()), other);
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
        assert!(this.servers.is_active(&ServerKey(OTHER.into())));
        assert_eq!(this.shown(), Shown::Workflows);
        let run = this.shown_workflow_run().unwrap();
        assert_eq!(run.id.as_str(), "run-1");
    });
    let page = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| {
            let page = workspace.read(cx).workflows.clone().unwrap();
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
