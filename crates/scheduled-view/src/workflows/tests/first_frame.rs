//! The open run is in its place from the first frame that has it.

use gpui_kit::{Bounds, Pixels, TestAppContext};
use jiff::Timestamp;
use tern_backend::WorkflowEvent;
use tern_protocol::ids::WorkflowRunId;
use tern_scheduled::testing;
use tern_scheduled::workflows::state::Workflows;

use super::{Shown, WorkflowsPage};

/// Parts of a flow, and of what is beside it.
const PARTS: [&str; 9] = [
    "workflow-heading",
    "workflow-flow-steps",
    "workflow-flow-map",
    "workflow-step-first-setup",
    "workflow-step-worker-2",
    "workflow-part",
    "workflow-question-question-1",
    "workflow-choice-question-1-none",
    "workflow-picked-step",
];

/// Where each of [`PARTS`] was last drawn, if it was.
fn places(shown: &mut Shown) -> [Option<Bounds<Pixels>>; PARTS.len()] {
    PARTS.map(|part| shown.cx.debug_bounds(part))
}

/// Opens a run with `open` on a page `width` wide, and checks its first frame
/// against the one that all it measured was taken in for.
fn check(width: f32, open: impl FnOnce(&mut Workflows), cx: &mut TestAppContext) {
    let mut shown = Shown::new(width, Some(testing::shaped_workflows(Timestamp::now())), cx);
    let (page, fake) = (shown.page.clone(), shown.fake.clone());
    shown.cx.update(|window, cx| {
        fake.update(cx, |fake, _| open(fake.workflows.as_mut().unwrap()));
        page.update(cx, WorkflowsPage::arrive);
        window.draw(cx).clear(cx);
    });
    let first = places(&mut shown);
    assert!(first.iter().flatten().count() > 3, "{first:?}");
    shown.draw();
    assert_eq!(first, places(&mut shown));
}

fn open(workflows: &mut Workflows, run: &str) {
    let run = Some(WorkflowRunId(run.into()));
    testing::open_workflow_run(workflows, run, Timestamp::now());
}

#[gpui_kit::test]
fn a_flow_beside_the_list_fits_at_once(cx: &mut TestAppContext) {
    check(1000., |workflows| open(workflows, "run-10"), cx);
}

#[gpui_kit::test]
fn a_flow_in_place_of_the_list_fits_at_once(cx: &mut TestAppContext) {
    check(420., |workflows| open(workflows, "run-10"), cx);
}

#[gpui_kit::test]
fn a_flow_with_workers_fits_at_once(cx: &mut TestAppContext) {
    check(1000., |workflows| open(workflows, "run-13"), cx);
}

#[gpui_kit::test]
fn a_flow_with_workers_in_place_of_the_list_fits_at_once(cx: &mut TestAppContext) {
    check(420., |workflows| open(workflows, "run-13"), cx);
}

/// Opens a run whose question comes with a result too long to show in full.
fn open_long(workflows: &mut Workflows) {
    open(workflows, "run-1");
    let mut detail = testing::workflow_run(Timestamp::now());
    detail.revision += 1;
    detail.steps[0].said = Some("One line of many.\n\n".repeat(20));
    workflows.receive(WorkflowEvent::Run(Box::new(detail)));
}

#[gpui_kit::test]
fn a_question_offers_all_of_a_long_result_at_once(cx: &mut TestAppContext) {
    check(1000., open_long, cx);
}

#[gpui_kit::test]
fn a_run_opened_at_a_step_starts_there(cx: &mut TestAppContext) {
    // What that step said is too long too.
    let at_step = |workflows: &mut Workflows| {
        open_long(workflows);
        workflows.pick_step(Some("first-answer".into()));
    };
    check(420., at_step, cx);
}
