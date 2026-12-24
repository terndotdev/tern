//! A step that works through a list, and the workers that take its place.

use gpui_kit::{Bounds, Pixels, TestAppContext, px, size};
use tern_l10n::Locale;
use tern_scheduled::testing::{self, split};
use tern_scheduled::workflows::Done;
use tern_scheduled::workflows::steps::Workers;

use super::super::text::text;
use super::{Shown, WorkflowsPage};

/// A run that is still splitting its work into at most six parts.
const SPLITTING: &str = "run-12";
/// One whose first part is made. Two agents work on the next, and two parts
/// wait for them.
const SPLIT: &str = "run-13";

const STEP: &str = "workflow-step-worker";
const WORKERS: [&str; 5] = [
    "workflow-step-worker-1",
    "workflow-step-worker-2",
    "workflow-step-worker-3",
    "workflow-step-worker-4",
    "workflow-step-worker-5",
];
const PICKER: &str = "agent-picker";
const APPLY: &str = "workflow-agent-apply";
const ROLE: &str = "workflow-agent-role";
const MISSED: &str = "workflow-agent-missed";

/// The page over `run`, high enough for all of it.
fn on<'a>(run: &str, cx: &'a mut TestAppContext) -> Shown<'a> {
    let mut shown = Shown::at(1200., run, cx);
    shown.cx.simulate_resize(size(px(1200.), px(1400.)));
    shown.draw();
    shown
}

impl Shown<'_> {
    /// Where the flow, the steps beside the workers and as many workers as show
    /// were last drawn.
    fn flow(&mut self) -> Vec<Bounds<Pixels>> {
        let around = [
            "workflow-flow",
            "workflow-step-split",
            "workflow-step-changes",
        ];
        let drawn = around.into_iter().chain(WORKERS);
        drawn
            .filter_map(|selector| self.cx.debug_bounds(selector))
            .collect()
    }
}

#[gpui_kit::test]
fn workers_stand_above_each_other_in_the_place_of_their_step(cx: &mut TestAppContext) {
    let mut shown = on(SPLITTING, cx);
    assert!(shown.shows(STEP) && !shown.shows(WORKERS[0]));
    shown.change(|workflows| testing::change_workflow_run(workflows, |detail| split(detail, 5)));
    assert!(!shown.shows(STEP));
    let [flow, before, after, workers @ ..] = &shown.flow()[..] else {
        panic!("the flow is not drawn");
    };
    assert_eq!(workers.len(), 5);
    for (worker, next) in workers.iter().zip(&workers[1..]) {
        assert_eq!((worker.left(), worker.size), (next.left(), next.size));
        assert!(worker.bottom() < next.top());
    }
    for worker in workers {
        assert_eq!(worker.intersect(flow), *worker);
        assert!(before.right() < worker.left() && worker.right() < after.left());
    }
}

#[gpui_kit::test]
fn workers_are_in_their_places_in_the_first_frame_that_has_them(cx: &mut TestAppContext) {
    for width in [1200., 420.] {
        let mut shown = Shown::at(width, SPLITTING, cx);
        shown.click(STEP);
        let (page, fake) = (shown.page.clone(), shown.fake.clone());
        shown.cx.update(|window, cx| {
            fake.update(cx, |fake, _| {
                let workflows = fake.workflows.as_mut().unwrap();
                testing::change_workflow_run(workflows, |detail| split(detail, 5));
            });
            page.update(cx, |_: &mut WorkflowsPage, cx| cx.notify());
            window.draw(cx).clear(cx);
        });
        let first = shown.flow();
        assert_eq!(first.len(), 8, "{width}");
        shown.draw();
        assert_eq!(shown.flow(), first, "{width}");
    }
}

#[gpui_kit::test]
fn a_worker_takes_the_focus_of_the_step_whose_place_it_took(cx: &mut TestAppContext) {
    let mut shown = on(SPLITTING, cx);
    shown.click(STEP);
    shown.change(|workflows| testing::change_workflow_run(workflows, |detail| split(detail, 3)));
    assert_eq!(shown.picked().as_deref(), Some("worker-1"));
    assert!(shown.shows("workflow-picked-step"));
    // The keys go on from there.
    shown.press("down enter");
    assert_eq!(shown.picked().as_deref(), Some("worker-2"));
    shown.press("right enter");
    assert_eq!(shown.picked().as_deref(), Some("changes"));
}

#[gpui_kit::test]
fn a_worker_that_has_not_started_is_given_another_agent(cx: &mut TestAppContext) {
    let mut shown = on(SPLIT, cx);
    // One that is done and one at work keep theirs.
    for worker in &WORKERS[..3] {
        shown.click(worker);
        assert!(shown.shows("workflow-agent") && !shown.shows(PICKER));
    }
    shown.click(WORKERS[4]);
    shown.pick_agent();
    shown.click(APPLY);
    assert_eq!(shown.changed(), ["worker-5"]);
    shown.answered(Ok(Done::AgentsChanged));

    shown.click(WORKERS[3]);
    shown.pick_agent();
    shown.click(ROLE);
    shown.click(APPLY);
    assert_eq!(shown.changed(), ["worker-4", "worker-5"]);
}

#[gpui_kit::test]
fn a_list_that_comes_closes_the_picker_and_says_so(cx: &mut TestAppContext) {
    let mut shown = on(SPLITTING, cx);
    // All of the workers take the agent that their step is given before.
    shown.click(STEP);
    shown.pick_agent();
    assert!(shown.shows(APPLY) && !shown.shows(ROLE));
    shown.change(|workflows| testing::change_workflow_run(workflows, |detail| split(detail, 3)));
    assert!(!shown.picker_is_open() && !shown.shows(APPLY));
    assert!(shown.shows(MISSED) && shown.shows(PICKER));
    shown.click("workflow-agent-missed-dismiss");
    assert!(!shown.shows(MISSED));
}

#[test]
fn a_worker_says_how_many_there_are_and_work_at_a_time() {
    let line = |locale, workers, at_once| (text(locale).workers_line)(workers, at_once);
    assert_eq!(
        line(Locale::English, Workers::InAll(5), Some(2)),
        "5 in all. At most 2 work at a time."
    );
    assert_eq!(
        line(Locale::Korean, Workers::UpTo(6), None),
        "최대 6개예요. 앞 단계의 결과에 따라 정해져요."
    );
}
