//! The Workflows tab under the pointer, on a fake server's runs.

use gpui_kit::{Entity, TestAppContext, VisualTestContext};
use jiff::Timestamp;
use tern_backend::{Event, WorkflowEvent};
use tern_connections::servers::ServerKey;
use tern_protocol::workflow::{WorkflowRunStatus, WorkflowRunsSnapshot};
use tern_scheduled::testing::{step_threads, workflow_runs};
use tern_sidebar_view::footer::Shown;

use crate::workspace::Workspace;
use crate::workspace::test_support::{
    self, SERVER, open_window, receive_workflows, turn_workflows,
};

const TAB: &str = "sidebar-tab-workflows";
const RUN: &str = "sidebar-run-run-2";
const STEP: &str = "sidebar-step-run-2-first-answer";

fn run(test: &str) {
    test_support::run_in_scratch(&format!("{}::{test}", module_path!()));
}

fn draw(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
}

fn shows(selector: &'static str, cx: &mut VisualTestContext) -> bool {
    cx.debug_bounds(selector).is_some()
}

fn press(selector: &'static str, cx: &mut VisualTestContext) {
    let bounds = cx.debug_bounds(selector);
    let at = bounds.unwrap_or_else(|| panic!("{selector} is not on screen"));
    cx.simulate_click(at.center(), Default::default());
    draw(cx);
}

/// A window on a server that runs workflows, with the threads `a` and `b` and
/// those of its runs' steps.
fn open_on_runs(cx: &mut TestAppContext) -> (Entity<Workspace>, &mut VisualTestContext) {
    let (workspace, cx) = open_window(cx);
    cx.update(|_, cx| {
        workspace.update(cx, |this, cx| {
            let server = this.servers.active_mut().unwrap();
            server.shell.threads.extend(step_threads(Timestamp::now()));
            this.sidebar_epoch += 1;
            receive_workflows(this, &ServerKey(SERVER.into()), cx);
        });
    });
    draw(cx);
    (workspace, cx)
}

fn receive_runs(
    runs: WorkflowRunsSnapshot,
    workspace: &Entity<Workspace>,
    cx: &mut VisualTestContext,
) {
    cx.update(|_, cx| {
        workspace.update(cx, |this, cx| {
            let runs = WorkflowEvent::Runs(Box::new(runs));
            this.receive(&ServerKey(SERVER.into()), Event::Workflows(runs), cx);
        });
    });
    draw(cx);
}

#[test]
fn the_tab_is_there_only_while_the_server_runs_workflows() {
    run("offered_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn offered_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_on_runs(cx);
    assert!(!shows(TAB, cx), "the server did not say so yet");
    assert!(shows("sidebar-thread-a", cx));

    cx.update(|_, cx| turn_workflows(true, &workspace, cx));
    draw(cx);
    press(TAB, cx);
    assert!(shows(RUN, cx) && !shows("sidebar-thread-a", cx));

    cx.update(|_, cx| turn_workflows(false, &workspace, cx));
    draw(cx);
    assert!(!shows(TAB, cx) && !shows(RUN, cx));
    assert!(shows("sidebar-thread-a", cx));
}

#[test]
fn the_tab_says_what_goes_on_beside_the_threads() {
    run("live_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn live_in_scratch(cx: &mut TestAppContext) {
    const NEEDS_REVIEW: &str = "sidebar-runs-need-review";
    const RUNNING: &str = "sidebar-runs-running";
    const FOOTER: &str = "sidebar-page-mark";
    let (workspace, cx) = open_on_runs(cx);
    cx.update(|_, cx| turn_workflows(true, &workspace, cx));
    draw(cx);
    // The threads are listed, without those of the steps.
    assert!(shows("sidebar-thread-a", cx));
    assert!(!shows("sidebar-thread-run-2-first-answer", cx));
    assert!(
        [NEEDS_REVIEW, RUNNING, FOOTER]
            .iter()
            .all(|mark| shows(mark, cx))
    );

    let mut runs = workflow_runs(Timestamp::now());
    runs.revision += 1;
    let running = runs
        .runs
        .iter_mut()
        .find(|run| run.run_id.as_str() == "run-2");
    let running = running.unwrap();
    running.status = WorkflowRunStatus::Completed;
    running.ended_at = Some(running.updated_at.clone());
    receive_runs(runs.clone(), &workspace, cx);
    assert!(shows(NEEDS_REVIEW, cx) && !shows(RUNNING, cx));

    runs.revision += 1;
    runs.questions.clear();
    for run in &mut runs.runs {
        run.status = WorkflowRunStatus::Completed;
        run.ended_at = Some(run.updated_at.clone());
    }
    receive_runs(runs, &workspace, cx);
    assert!(
        [NEEDS_REVIEW, RUNNING, FOOTER]
            .iter()
            .all(|mark| !shows(mark, cx))
    );
}

#[test]
fn a_run_opens_its_page_and_a_step_its_thread() {
    run("open_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn open_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_on_runs(cx);
    cx.update(|_, cx| turn_workflows(true, &workspace, cx));
    draw(cx);
    press(TAB, cx);
    let open = |cx: &mut VisualTestContext| {
        workspace.read_with(cx, |this, _| {
            let server = this.servers.active().unwrap();
            let run = server.workflows.open_run();
            let run = run.map(|run| (run.id().to_string(), run.step().map(str::to_owned)));
            let thread = this.selected.as_ref().map(|thread| thread.0.clone());
            (this.shown(), run, thread)
        })
    };

    press(RUN, cx);
    let run = |step: Option<&str>| Some(("run-2".to_owned(), step.map(str::to_owned)));
    assert_eq!(open(cx), (Shown::Workflows, run(None), None));

    // The step's thread takes the page's place, under a bar that leads back.
    press(STEP, cx);
    let thread = Some("run-2-first-answer".to_owned());
    assert_eq!(open(cx), (Shown::Thread, None, thread.clone()));
    press("step-bar-run", cx);
    assert_eq!(
        open(cx),
        (Shown::Workflows, run(Some("first-answer")), thread.clone())
    );

    // The way to the page leaves the run that is open on it.
    press("sidebar-workflows-page", cx);
    assert_eq!(open(cx), (Shown::Workflows, None, thread));

    // A thread of no run has no bar.
    press("sidebar-tab-threads", cx);
    press("sidebar-thread-a", cx);
    assert_eq!(open(cx), (Shown::Thread, None, Some("a".into())));
    assert!(!shows("step-bar", cx));
}

#[test]
fn searching_the_threads_lists_them() {
    run("search_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn search_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_on_runs(cx);
    cx.update(|_, cx| turn_workflows(true, &workspace, cx));
    draw(cx);
    press(TAB, cx);
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| this.focus_thread_search(window, cx));
    });
    draw(cx);
    assert!(shows("sidebar-thread-a", cx) && !shows(RUN, cx));
}
