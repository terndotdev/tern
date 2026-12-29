//! What the list of the page leads to, and its keys.

use gpui_kit::{ScrollDelta, ScrollEvent, point};

use super::*;

const RUN: &str = "workflow-run-run-1";
const STEP: &str = "sidebar-step-thread-first-answer";

/// Runs on a server that keeps definitions, so that it has a library and
/// schedules too.
fn library() -> Workflows {
    testing::workflow_library(Timestamp::now())
}

#[gpui_kit::test]
fn the_library_opens_from_the_start_button_beside_the_list(cx: &mut TestAppContext) {
    const ENTRY: &str = "workflow-entry-compare-implementations";
    const DRAFT: &str = "Fix, then review";
    let mut shown = Shown::new(1000., Some(library()), cx);
    shown.click("workflow-launch");
    let offered = menus::items(shown.cx);
    assert_eq!(offered.last().unwrap(), "Manage");
    shown.pick("Manage");
    assert_eq!(shown.asked(), ["definitions"]);
    assert!(shown.shows(ENTRY) && shown.shows(RUN));
    // Back goes to the runs first.
    shown.press("escape");
    assert!(!shown.shows(ENTRY) && shown.asked().is_empty());

    // A draft is read there before it starts, and what is approved starts.
    shown.click("workflow-launch");
    let draft = offered.iter().position(|item| item.contains(DRAFT));
    assert_eq!(
        draft, None,
        "it is no plain item, as it says where it stands"
    );
    shown.pick("Release notes");
    assert!(shown.is_open());
}

#[gpui_kit::test]
fn a_schedule_opens_from_its_shelf(cx: &mut TestAppContext) {
    const SCHEDULE: &str = "workflow-schedule-nightly";
    let mut shown = Shown::new(1000., Some(library()), cx);
    shown.resize(1000., 1200.);
    assert!(!shown.shows(SCHEDULE));
    shown.click(SCHEDULES);
    shown.click(SCHEDULE);
    assert!(shown.shows("workflow-schedule-edit") && shown.shows(RUN));
    assert!(!shown.shows("workflow-back"));
    // A run takes its place.
    shown.click(RUN);
    assert!(shown.shows("workflow-run-title") && !shown.shows("workflow-schedule"));
}

#[gpui_kit::test]
fn the_keys_go_from_the_page_through_the_runs_and_their_threads(cx: &mut TestAppContext) {
    let mut shown = Shown::new(1000., loaded(), cx);
    // The page has the focus, and the first is the run that asks something.
    shown.press("down enter");
    assert_eq!(shown.open_run().as_deref(), Some("run-1"));
    shown.press("down enter");
    assert_eq!(shown.asked(), ["thread-first-answer"]);
    // Tab stops at one row, and at the button that hides its threads.
    shown.press("up tab enter");
    assert!(!shown.shows(STEP));
    shown.press("down enter");
    assert_eq!(shown.open_run().as_deref(), Some("run-3"));
    // The line over the first run folds its project.
    shown.press("home enter");
    assert!(shown.listed().is_empty());
    shown.press("escape");
    assert_eq!(shown.asked(), ["close"]);
}

#[gpui_kit::test]
fn a_thread_shows_the_step_it_works_for(cx: &mut TestAppContext) {
    let mut shown = Shown::new(1000., loaded(), cx);
    menus::right_click("sidebar-step-run-2-first-answer", shown.cx);
    shown.pick("Show in Run");
    assert_eq!(shown.open_run().as_deref(), Some("run-2"));
    assert_eq!(shown.picked().as_deref(), Some("first-answer"));
    assert!(shown.shows("workflow-picked-step"));
    // The step has the keys.
    shown.press("enter");
    assert_eq!(shown.picked(), None);
}

#[gpui_kit::test]
fn a_run_opened_from_elsewhere_is_in_view(cx: &mut TestAppContext) {
    const LAST: &str = "workflow-run-run-5";
    let mut shown = Shown::new(1000., loaded(), cx);
    shown.resize(1000., 300.);
    let in_view = |shown: &mut Shown| {
        let at = shown.cx.debug_bounds(LAST);
        at.is_some_and(|at| at.bottom() <= px(300.))
    };
    shown.change(|workflows| {
        let run = Some(WorkflowRunId("run-5".into()));
        testing::open_workflow_run(workflows, run, Timestamp::now());
    });
    assert!(!shown.shows(LAST), "what ended is folded");
    shown.page.update(shown.cx, WorkflowsPage::arrive);
    shown.draw();
    assert!(in_view(&mut shown));
    // Only once: the user goes on from there.
    let list = shown.place("workflow-list").center();
    shown.cx.simulate_event(ScrollEvent {
        position: list,
        delta: ScrollDelta::Pixels(point(px(0.), px(2000.))),
        ..Default::default()
    });
    shown.draw();
    assert!(!in_view(&mut shown));
    shown.click(PROJECT);
    assert!(!shown.shows(RUN));
}
