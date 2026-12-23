//! The steps of the open run as a flow, and as a list where there is no room
//! for one.

use gpui_kit::{Bounds, Pixels, TestAppContext, point, px, size};
use jiff::Timestamp;
use tern_backend::{ConnectionStatus, WorkflowEvent};
use tern_protocol::ids::WorkflowRunId;
use tern_protocol::workflow::{WorkflowRunDetail, WorkflowStepStatus};
use tern_scheduled::testing;
use tern_scheduled::workflows::state::Workflows;

use super::Shown;

const JOINED: [&str; 7] = [
    "workflow-step-first-setup",
    "workflow-step-second-setup",
    "workflow-step-first-implementation",
    "workflow-step-second-implementation",
    "workflow-step-first-checks",
    "workflow-step-second-checks",
    "workflow-step-comparison",
];

impl<'a> Shown<'a> {
    /// The page `width` wide, where `run` was opened, a run of some shape.
    fn at(width: f32, run: &str, cx: &'a mut TestAppContext) -> Self {
        let now = Timestamp::now();
        let mut shown = Self::new(width, Some(testing::shaped_workflows(now)), cx);
        let run = Some(WorkflowRunId(run.into()));
        shown.change(|workflows| testing::open_workflow_run(workflows, run, now));
        shown
    }

    fn resize(&mut self, width: f32) {
        self.cx.simulate_resize(size(px(width), px(500.)));
        self.draw();
    }

    fn place(&mut self, selector: &'static str) -> Bounds<Pixels> {
        let bounds = self.cx.debug_bounds(selector);
        bounds.unwrap_or_else(|| panic!("no {selector}"))
    }

    /// Whether all of a step is in view.
    fn in_view(&mut self, step: &'static str) -> bool {
        let (flow, step) = (self.place("workflow-flow"), self.place(step));
        flow.contains(&step.origin) && flow.contains(&step.bottom_right())
    }

    /// Takes in what the server sends of the open run after `change`.
    fn receive(&mut self, change: impl FnOnce(&mut WorkflowRunDetail)) {
        self.change(|workflows| {
            let open = workflows.open_run().unwrap();
            let mut detail = open.detail().unwrap().clone();
            detail.revision += 1;
            change(&mut detail);
            workflows.receive(WorkflowEvent::Run(Box::new(detail)));
        });
    }
}

#[gpui_kit::test]
fn steps_stay_where_they_are_while_the_run_goes_on(cx: &mut TestAppContext) {
    let mut shown = Shown::at(1100., "run-10", cx);
    shown.click("workflow-step-first-checks");
    let places = |shown: &mut Shown| JOINED.map(|step| shown.place(step));
    let before = places(&mut shown);
    // Its last step is out of view, and stays there.
    assert!(!shown.in_view("workflow-step-comparison"));

    shown.receive(|detail| {
        let step = &mut detail.steps[4];
        step.status = WorkflowStepStatus::Failed;
        step.attempts = 12;
        step.detail = Some("The provider is not signed in. ".repeat(20));
        step.ended_at = Some(Timestamp::now().to_string());
    });
    assert_eq!(places(&mut shown), before);
    assert_eq!(shown.picked().as_deref(), Some("first-checks"));
    shown.change(|workflows| {
        workflows.status(&ConnectionStatus::Disconnected("The network went.".into()));
    });
    // Only the line that says so moves it down, all of it alike.
    let moved = places(&mut shown);
    let down = moved[0].top() - before[0].top();
    for (before, now) in before.iter().zip(&moved) {
        assert_eq!(now.origin, before.origin + point(px(0.), down));
        assert_eq!(now.size, before.size);
    }

    // Another run opens anew.
    shown.change(|workflows| {
        let run = Some(WorkflowRunId("run-8".into()));
        testing::open_workflow_run(workflows, run, Timestamp::now());
    });
    assert!(shown.in_view("workflow-step-setup"));
}

#[gpui_kit::test]
fn a_long_name_is_no_larger_than_any_other(cx: &mut TestAppContext) {
    let mut shown = Shown::at(1100., "run-10", cx);
    let before = shown.place("workflow-step-second-setup");
    shown.receive(|detail| {
        let long = "first-setup-of-a-name-far-too-long-for-its-card".repeat(5);
        detail.plan.as_mut().unwrap().start[0] = long.clone();
        detail.plan.as_mut().unwrap().steps[0].name = long.clone();
        detail.steps[0].name = long;
    });
    assert_eq!(shown.place("workflow-step-second-setup"), before);
}

#[gpui_kit::test]
fn a_run_opens_at_the_step_it_is_at(cx: &mut TestAppContext) {
    // The approval is the fourth of five steps in a row.
    let mut shown = Shown::at(1000., "run-9", cx);
    assert!(shown.in_view("workflow-step-approval"));
    assert!(!shown.in_view("workflow-step-implementation"));
    // In a low window, the flow is below what the run says of itself.
    shown.cx.simulate_resize(size(px(1000.), px(320.)));
    shown.draw();
    assert!(shown.place("workflow-step-implementation").bottom() > px(320.));
    // Opened at a step, it shows that one, and the arrows go on from it.
    shown.change(|workflows| workflows.pick_step(Some("implementation".into())));
    shown.page.update(shown.cx, super::WorkflowsPage::arrive);
    shown.draw();
    assert!(shown.in_view("workflow-step-implementation"));
    assert!(shown.place("workflow-step-implementation").bottom() < px(320.));
    shown.press("right enter");
    assert_eq!(shown.picked().as_deref(), Some("review"));
}

#[gpui_kit::test]
fn the_arrows_reach_every_step_and_follow_the_lines(cx: &mut TestAppContext) {
    let mut shown = Shown::at(1000., "run-10", cx);
    shown.click("workflow-step-second-implementation");
    assert!(shown.shows("workflow-picked-step"));
    shown.press("right right enter");
    assert_eq!(shown.picked().as_deref(), Some("comparison"));
    assert!(shown.in_view("workflow-step-comparison"));
    shown.press("left left left enter");
    assert_eq!(shown.picked().as_deref(), Some("first-setup"));
    assert!(shown.in_view("workflow-step-first-setup"));
    // Down goes through them in the order of the plan, as in a list.
    for step in JOINED {
        shown.press("enter");
        if shown.picked().is_none() {
            shown.press("enter");
        }
        let picked = shown.picked().unwrap();
        assert_eq!(format!("workflow-step-{picked}"), step);
        assert!(shown.in_view(step), "{step}");
        shown.press("down");
    }
}

#[gpui_kit::test]
fn a_page_too_narrow_for_the_flow_lists_the_same_steps(cx: &mut TestAppContext) {
    let mut shown = Shown::at(390., "run-10", cx);
    assert!(!shown.shows("workflow-flow"));
    for (at, step) in JOINED.iter().enumerate().skip(1) {
        assert!(shown.place(step).top() > shown.place(JOINED[at - 1]).top());
    }
    shown.press("down down enter");
    assert_eq!(shown.picked().as_deref(), Some("second-setup"));
    // There are no lines to follow.
    shown.press("right enter");
    assert_eq!(shown.picked(), None);
    shown.press("enter");
    assert!(!shown.shows("workflow-picked-step"));

    // The flow has the same step picked, and the focus stays on it.
    shown.resize(450.);
    assert!(shown.shows("workflow-flow"));
    assert!(shown.shows("workflow-picked-step"));
    shown.press("right enter");
    assert_eq!(shown.picked().as_deref(), Some("second-implementation"));
}

#[gpui_kit::test]
fn a_step_opens_its_thread_and_is_not_picked(cx: &mut TestAppContext) {
    let mut shown = Shown::at(1000., "run-10", cx);
    shown.click("workflow-step-thread-second-implementation");
    assert_eq!(shown.asked(), ["thread-second-implementation"]);
    assert_eq!(shown.picked(), None);
    assert!(!shown.shows("workflow-step-thread-first-setup"));
}

#[gpui_kit::test]
fn time_goes_on_only_while_a_step_is_known_to_be_under_way(cx: &mut TestAppContext) {
    let mut shown = Shown::at(1000., "run-10", cx);
    let ticks = |shown: &mut Shown| {
        shown
            .page
            .read_with(shown.cx, |page, _| page.clock.is_some())
    };
    assert!(ticks(&mut shown));
    let gone = ConnectionStatus::Disconnected("The network went.".into());
    shown.change(|workflows| workflows.status(&gone));
    assert!(!ticks(&mut shown));

    shown.change(|workflows: &mut Workflows| {
        *workflows = testing::workflows(Timestamp::now());
        let run = Some(WorkflowRunId("run-4".into()));
        testing::open_workflow_run(workflows, run, Timestamp::now());
    });
    assert!(shown.shows("workflow-flow"));
    assert!(!ticks(&mut shown));
}
