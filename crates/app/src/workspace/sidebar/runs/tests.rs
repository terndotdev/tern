//! The buttons over the sidebar and the workflows it lists, under the pointer, on
//! a fake server's runs.

use gpui_kit::{Entity, Focusable as _, TestAppContext, VisualTestContext};
use jiff::Timestamp;
use tern_backend::{Event, WorkflowEvent};
use tern_connections::servers::{ServerKey, ServerRun};
use tern_protocol::ids::{ThreadId, WorkflowRunId};
use tern_protocol::workflow::{WorkflowRunStatus, WorkflowRunsSnapshot, WorkflowThread};
use tern_scheduled::testing::{step_threads, workflow_runs};
use tern_scheduled_view::workflows::PageAsk;
use tern_sidebar_view::footer::Shown;
use tern_sidebar_view::tabs::Tab;

use crate::workspace::Workspace;
use crate::workspace::test_support::{
    self, SERVER, open_window, receive_workflows, turn_workflows,
};
use crate::workspace::workflows::tests::ask;

const THREADS: &str = "sidebar-tab-threads";
const TAB: &str = "sidebar-tab-workflows";
const BACK: &str = "sidebar-back";
const RUN: &str = "workflow-run-run-2";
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
            let steps = step_threads(Timestamp::now());
            this.change_shell(|shell| shell.threads.extend(steps), cx);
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

/// What the sidebar lists, and what shows beside it.
#[derive(Debug, PartialEq)]
struct On {
    tab: Tab,
    shown: Shown,
    /// Whether the workflows are listed in the sidebar, or on the page.
    list: Option<&'static str>,
}

fn on(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> On {
    draw(cx);
    let list = cx.debug_bounds("workflow-list");
    let edge = cx.update(|window, cx| {
        let width = workspace.read(cx).sidebar_width(window, cx);
        gpui_kit::px(width)
    });
    workspace.read_with(cx, |this, _| On {
        tab: this.sidebar_tab(),
        shown: this.shown(),
        list: list.map(|list| {
            let aside = !this.state.sidebar_hidden() && list.right() <= edge;
            if aside { "sidebar" } else { "page" }
        }),
    })
}

/// Hides the sidebar or shows it.
fn hide(hidden: bool, workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> On {
    workspace.update(cx, |this, cx| {
        this.hide_sidebar(hidden, cx);
    });
    on(workspace, cx)
}

const PAGE: On = On {
    tab: Tab::Workflows,
    shown: Shown::Workflows,
    list: Some("sidebar"),
};

const CONVERSATION: On = On {
    tab: Tab::Threads,
    shown: Shown::Thread,
    list: None,
};

/// The thread of a step, which the list led to.
const STEP_THREAD: On = On {
    shown: Shown::Thread,
    ..PAGE
};

/// The window on a server that runs workflows, once it said so.
fn turned_on(cx: &mut TestAppContext) -> (Entity<Workspace>, &mut VisualTestContext) {
    let (workspace, cx) = open_on_runs(cx);
    cx.update(|_, cx| turn_workflows(true, &workspace, cx));
    draw(cx);
    (workspace, cx)
}

/// The run that is open with the step picked in it, and the thread under the
/// page.
type Open = (Option<(String, Option<String>)>, Option<String>);

fn opened(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Open {
    workspace.read_with(cx, |this, _| {
        let run = this.state.workflows().unwrap().open_run();
        let run = run.map(|run| (run.id().to_string(), run.step().map(str::to_owned)));
        (run, this.state.selected().map(|thread| thread.0.clone()))
    })
}

#[test]
fn the_buttons_are_there_only_while_the_server_runs_workflows() {
    run("offered_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn offered_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_on_runs(cx);
    assert!(!shows(TAB, cx), "the server did not say so yet");
    cx.update(|_, cx| turn_workflows(true, &workspace, cx));
    draw(cx);
    assert!(shows(TAB, cx) && shows(THREADS, cx));
    // The threads are listed, without those of the steps.
    assert!(shows("sidebar-thread-a", cx));
    assert!(!shows("sidebar-thread-run-2-first-answer", cx));
    press(TAB, cx);
    assert!(shows(RUN, cx) && !shows("sidebar-thread-a", cx));
    assert!(!shows(BACK, cx), "the buttons lead back");

    // The page stays, with its list on itself and the footer's way back. The list
    // is there also while the sidebar is hidden, which has the threads.
    cx.update(|_, cx| turn_workflows(false, &workspace, cx));
    let list = Some("page");
    let tab = Tab::Threads;
    let on_page = On { tab, list, ..PAGE };
    assert_eq!(hide(true, &workspace, cx), on_page);
    assert_eq!(hide(false, &workspace, cx), on_page);
    assert!(!shows(TAB, cx) && shows("sidebar-thread-a", cx));
    press(BACK, cx);
    assert_eq!(on(&workspace, cx), CONVERSATION);
}

#[test]
fn the_workflows_are_marked_while_some_go_on() {
    run("live_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn live_in_scratch(cx: &mut TestAppContext) {
    const MARK: &str = "sidebar-runs-mark";
    let (workspace, cx) = turned_on(cx);
    assert!(shows(MARK, cx));
    let mut runs = workflow_runs(Timestamp::now());
    runs.revision += 1;
    runs.questions.clear();
    for run in &mut runs.runs {
        run.status = WorkflowRunStatus::Completed;
        run.ended_at = Some(run.updated_at.clone());
    }
    receive_runs(runs, &workspace, cx);
    assert!(!shows(MARK, cx));
}

#[test]
fn the_buttons_go_between_the_page_and_the_conversation() {
    run("page_tab_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn page_tab_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = turned_on(cx);
    press("sidebar-thread-a", cx);
    assert_eq!(on(&workspace, cx), CONVERSATION);
    press(TAB, cx);
    assert_eq!(on(&workspace, cx), PAGE);
    press(RUN, cx);
    // The one that is on already changes nothing.
    press(TAB, cx);
    assert_eq!(on(&workspace, cx), PAGE);
    let thread = Some("a".to_owned());
    let run = Some(("run-2".to_owned(), None));
    assert_eq!(opened(&workspace, cx), (run, thread.clone()));
    press(THREADS, cx);
    assert_eq!(on(&workspace, cx), CONVERSATION);
    assert_eq!(opened(&workspace, cx), (None, thread));

    // Another page takes this one's place, with the threads in the sidebar.
    press(TAB, cx);
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| this.open_archive(window, cx));
    });
    let shown = Shown::Archive;
    assert_eq!(
        on(&workspace, cx),
        On {
            shown,
            ..CONVERSATION
        }
    );
}

#[test]
fn the_list_stays_beside_the_thread_of_a_step() {
    run("open_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn open_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = turned_on(cx);
    press(TAB, cx);
    press(RUN, cx);
    let run = |step: Option<&str>| Some(("run-2".to_owned(), step.map(str::to_owned)));
    assert_eq!(opened(&workspace, cx), (run(None), None));

    // The step's thread takes the page's place, under a bar that leads back.
    press(STEP, cx);
    let thread = Some("run-2-first-answer".to_owned());
    assert_eq!(on(&workspace, cx), STEP_THREAD);
    assert_eq!(opened(&workspace, cx), (None, thread.clone()));
    press("step-bar-run", cx);
    assert_eq!(on(&workspace, cx), PAGE);
    assert_eq!(
        opened(&workspace, cx),
        (run(Some("first-answer")), thread.clone())
    );

    // Another step's thread, from the bar over the one of the first, has the list
    // beside it as well.
    press(STEP, cx);
    press("step-bar-steps", cx);
    cx.simulate_keystrokes("down down enter");
    assert_eq!(on(&workspace, cx), STEP_THREAD);
    let other = Some("run-2-second-answer".to_owned());
    assert_eq!(opened(&workspace, cx), (None, other));

    // A run in the list brings the page back, and so does the button.
    press(STEP, cx);
    press(RUN, cx);
    assert_eq!(on(&workspace, cx), PAGE);
    assert_eq!(opened(&workspace, cx), (run(None), thread.clone()));
    press(STEP, cx);
    press(THREADS, cx);
    assert_eq!(on(&workspace, cx), CONVERSATION);
    assert_eq!(opened(&workspace, cx), (None, thread));

    // A thread that is listed among the others has no bar.
    press("sidebar-thread-a", cx);
    assert_eq!(on(&workspace, cx), CONVERSATION);
    assert!(!shows("step-bar", cx));
}

#[test]
fn another_thread_puts_the_threads_back() {
    run("other_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn other_in_scratch(cx: &mut TestAppContext) {
    type Leave = fn(&mut Workspace, &mut gpui_kit::Window, &mut gpui_kit::Context<Workspace>);
    let ways: [Leave; 2] = [
        |this, _, cx| this.select(Some(ThreadId("b".into())), cx),
        |this, window, cx| this.focus_thread_search(window, cx),
    ];
    let (workspace, cx) = turned_on(cx);
    for leave in ways {
        press(TAB, cx);
        press(STEP, cx);
        assert_eq!(on(&workspace, cx), STEP_THREAD);
        cx.update(|window, cx| workspace.update(cx, |this, cx| leave(this, window, cx)));
        assert_eq!(on(&workspace, cx), CONVERSATION);
        assert!(shows("sidebar-thread-a", cx) && !shows(RUN, cx));
    }
}

#[test]
fn a_run_from_an_alert_is_in_the_sidebar() {
    run("alert_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn alert_in_scratch(cx: &mut TestAppContext) {
    const ENDED: &str = "workflow-run-run-4";
    let (workspace, cx) = turned_on(cx);
    let alert = ServerRun::new(ServerKey(SERVER.into()), WorkflowRunId("run-4".into())).key();
    let found = cx.update(|_, cx| workspace.update(cx, |this, cx| this.open_notified(&alert, cx)));
    assert!(found);
    assert_eq!(on(&workspace, cx), PAGE);
    // What ended is folded until then.
    draw(cx);
    assert!(shows(ENDED, cx));
    let run = Some(("run-4".to_owned(), None));
    assert_eq!(opened(&workspace, cx), (run, None));
}

#[test]
fn the_list_goes_and_comes_back_with_the_sidebar() {
    run("hidden_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn hidden_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = turned_on(cx);
    press(TAB, cx);
    assert_eq!(hide(true, &workspace, cx), On { list: None, ..PAGE });
    assert_eq!(hide(false, &workspace, cx), PAGE);

    // The thread of a step has the list beside it once the sidebar is back, as if
    // that had never been hidden.
    hide(true, &workspace, cx);
    cx.update(|window, cx| {
        let thread = WorkflowThread {
            thread_id: ThreadId("run-2-first-answer".into()),
            environment_id: None,
        };
        ask(&workspace, PageAsk::OpenThread(thread), window, cx);
    });
    let hidden = On {
        list: None,
        ..STEP_THREAD
    };
    assert_eq!(on(&workspace, cx), hidden);
    assert_eq!(hide(false, &workspace, cx), STEP_THREAD);
}

#[test]
fn the_keys_leave_the_list_with_the_sidebar() {
    run("focus_in_scratch");
}

/// Beside the thread of a step the focus stayed in the list that was gone, where no
/// key led anywhere.
#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn focus_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = turned_on(cx);
    press(TAB, cx);
    let search = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| {
            workspace.update(cx, |this, cx| this.focus_workflow_search(window, cx));
        });
        draw(cx);
    };
    // On the page.
    search(cx);
    hide(true, &workspace, cx);
    cx.update(|window, cx| {
        let page = workspace.read(cx).stage.pages.workflows().unwrap().clone();
        assert!(page.focus_handle(cx).is_focused(window));
    });
    // Beside the thread of a step, where the page is not drawn. The panel that comes
    // with the thread takes the focus back the first time.
    hide(false, &workspace, cx);
    press(STEP, cx);
    for _ in 0..2 {
        hide(false, &workspace, cx);
        search(cx);
        hide(true, &workspace, cx);
        cx.update(|window, cx| {
            assert!(
                workspace
                    .read(cx)
                    .stage
                    .chrome
                    .focus_handle
                    .is_focused(window)
            )
        });
    }
}

#[test]
fn a_page_that_closes_gives_the_keys_to_no_list_that_is_gone() {
    run("given_back_in_scratch");
}

/// Hidden while the settings or the page were open, the sidebar got the focus back
/// that it had before them, and no key led anywhere.
#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn given_back_in_scratch(cx: &mut TestAppContext) {
    type Act = fn(&mut Workspace, &mut gpui_kit::Window, &mut gpui_kit::Context<Workspace>);
    let (workspace, cx) = turned_on(cx);
    let act = |act: Act, cx: &mut VisualTestContext| {
        cx.update(|window, cx| workspace.update(cx, |this, cx| act(this, window, cx)));
        draw(cx);
    };
    let set_hidden = |hidden: bool, cx: &mut VisualTestContext| {
        workspace.update(cx, |this, cx| {
            this.hide_sidebar(hidden, cx);
        });
        draw(cx);
    };
    // From the settings to the page, whose list had the focus.
    press(TAB, cx);
    act(
        |this, window, cx| this.focus_workflow_search(window, cx),
        cx,
    );
    act(|this, window, cx| this.open_settings(window, cx), cx);
    set_hidden(true, cx);
    act(|this, window, cx| this.close_settings(window, cx), cx);
    cx.update(|window, cx| {
        let page = workspace.read(cx).stage.pages.workflows().unwrap().clone();
        assert!(page.focus_handle(cx).is_focused(window));
    });
    // From the page to the conversation, beside which the threads had it. In the
    // sidebar it goes back there.
    for hidden in [false, true] {
        act(|this, window, cx| this.focus_thread_search(window, cx), cx);
        act(|this, window, cx| this.open_workflows(window, cx), cx);
        set_hidden(hidden, cx);
        act(|this, window, cx| this.close_workflows(window, cx), cx);
        cx.update(|window, cx| {
            let this = workspace.read(cx);
            assert_eq!(this.stage.chrome.focus_handle.is_focused(window), hidden);
            assert_eq!(
                this.stage
                    .chrome
                    .sidebar
                    .search
                    .focus_handle(cx)
                    .is_focused(window),
                !hidden
            );
        });
    }
}

#[test]
fn find_goes_to_the_search_of_what_the_sidebar_lists() {
    run("find_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn find_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = turned_on(cx);
    let find = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| {
            workspace.update(cx, |this, cx| this.find_in_thread(window, cx));
        });
        draw(cx);
        cx.simulate_input("queue");
        draw(cx);
        workspace.read_with(cx, |this, cx| {
            this.stage
                .chrome
                .sidebar
                .search
                .read(cx)
                .value()
                .to_string()
        })
    };
    press(TAB, cx);
    assert_eq!(find(cx), "");
    assert!(shows(RUN, cx) && !shows("workflow-run-run-1", cx));
    // The sidebar comes back with the list.
    press(RUN, cx);
    assert_eq!(hide(true, &workspace, cx).list, None);
    find(cx);
    assert_eq!(on(&workspace, cx), PAGE);
    // Beside a conversation it is the threads' again.
    press(THREADS, cx);
    press("sidebar-thread-a", cx);
    cx.update(|window, cx| {
        let focus = workspace.read(cx).stage.chrome.sidebar.focus.clone();
        focus.focus(window, cx);
    });
    assert_eq!(find(cx), "queue");
}

#[test]
fn the_projects_are_those_of_the_thread_list() {
    run("projects_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn projects_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = turned_on(cx);
    workspace.update(cx, |this, _| {
        let listed = this
            .state
            .sidebar_listing(Timestamp::now())
            .entries
            .into_iter();
        let listed = listed.filter_map(|entry| match entry {
            tern_sidebar::Entry::Group(group) => Some((group.key, group.title, group.project)),
            _ => None,
        });
        let projects = this.listed_projects().into_iter();
        let projects = projects.map(|project| {
            let first = project.ids[0].clone();
            (project.key, project.name.to_string(), first)
        });
        assert!(projects.eq(listed));
    });
}
