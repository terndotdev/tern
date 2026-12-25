//! The steps of the open run as a flow.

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

impl Shown<'_> {
    fn resize(&mut self, width: f32, height: f32) {
        self.cx.simulate_resize(size(px(width), px(height)));
        self.draw();
    }

    fn place(&mut self, selector: &'static str) -> Bounds<Pixels> {
        let bounds = self.cx.debug_bounds(selector);
        bounds.unwrap_or_else(|| panic!("no {selector}"))
    }

    /// Where the steps of [`JOINED`] are in the flow, and how large.
    fn places(&mut self) -> [Bounds<Pixels>; 7] {
        let flow = self.place("workflow-flow").origin;
        JOINED.map(|step| {
            let step = self.place(step);
            Bounds::new(point(step.left() - flow.x, step.top() - flow.y), step.size)
        })
    }

    /// Whether all of the flow of [`JOINED`] is in the window.
    fn in_view(&mut self) -> bool {
        let window = self.cx.update(|window, _| window.viewport_size());
        let window = Bounds::new(point(px(0.), px(0.)), window);
        let flow = self.place("workflow-flow");
        let within =
            |inner: Bounds<Pixels>, outer: Bounds<Pixels>| inner.intersect(&outer) == inner;
        within(flow, window) && JOINED.iter().all(|step| within(self.place(step), flow))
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
fn all_of_a_flow_shows_at_any_size_of_the_page(cx: &mut TestAppContext) {
    let mut shown = Shown::at(1600., "run-10", cx);
    shown.resize(1600., 900.);
    let full = shown.places();
    assert!(shown.in_view());
    assert_eq!(full[0].size, size(px(200.), px(78.)));

    let mut before = full[0].size.width;
    for (width, height) in [
        (1100., 900.),
        (800., 900.),
        // The run is alone on the page from here on.
        (420., 900.),
        (200., 900.),
    ] {
        shown.resize(width, height);
        assert!(shown.in_view(), "{width}");
        let places = shown.places();
        let step = places[0].size;
        assert!(step.width < before, "{width}");
        before = step.width;
        // Smaller, but the same picture. What is drawn sits on whole pixels.
        let zoom = step.width / full[0].size.width;
        for (now, full) in places.iter().zip(&full) {
            for (now, full) in [
                (now.left() - places[0].left(), full.left() - px(18.)),
                (now.top() - places[0].top(), full.top() - px(18.)),
                (now.size.height, full.size.height),
            ] {
                assert!(
                    (now - full * zoom).abs() <= px(2.),
                    "{width}: {now} of {full}"
                );
            }
        }
        // What is in a card shrinks with it.
        let card = shown.place("workflow-step-first-implementation");
        let button = shown.place("workflow-step-thread-first-implementation");
        assert_eq!(button.intersect(&card), button, "{width}");
    }

    // Low pages count too, and the flow grows back with the page.
    shown.click("workflow-step-first-setup");
    shown.resize(1600., 260.);
    shown.press("down");
    assert!(shown.in_view());
    assert!(shown.places()[0].size.height < full[0].size.height);
    shown.resize(1600., 900.);
    assert_eq!(shown.places(), full);
}

#[gpui_kit::test]
fn steps_stay_where_they_are_while_the_run_goes_on(cx: &mut TestAppContext) {
    let mut shown = Shown::at(1100., "run-10", cx);
    shown.click("workflow-step-first-checks");
    let before = shown.places();
    shown.receive(|detail| {
        let step = &mut detail.steps[4];
        step.status = WorkflowStepStatus::Failed;
        step.attempts = 12;
        step.detail = Some("The provider is not signed in. ".repeat(20));
        step.ended_at = Some(Timestamp::now().to_string());
    });
    assert_eq!(shown.places(), before);
    assert_eq!(shown.picked().as_deref(), Some("first-checks"));
    shown.change(|workflows| {
        workflows.status(&ConnectionStatus::Disconnected("The network went.".into()));
    });
    assert_eq!(shown.places(), before);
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
fn a_run_opened_at_a_step_scrolls_to_its_flow(cx: &mut TestAppContext) {
    let mut shown = Shown::at(1000., "run-10", cx);
    // In a low window, the flow is below what the run says of itself.
    shown.resize(1000., 320.);
    assert!(!shown.in_view());
    shown.change(|workflows| workflows.pick_step(Some("second-setup".into())));
    shown.page.update(shown.cx, super::WorkflowsPage::arrive);
    shown.draw();
    assert!(shown.in_view());
    // The arrows go on from it.
    shown.press("right enter");
    assert_eq!(shown.picked().as_deref(), Some("second-implementation"));

    // Another run opens at its top.
    shown.change(|workflows| {
        let run = Some(WorkflowRunId("run-8".into()));
        testing::open_workflow_run(workflows, run, Timestamp::now());
    });
    assert!(shown.place("workflow-run-title").top() > px(0.));
}

#[gpui_kit::test]
fn all_of_what_a_step_said_opens_in_its_box(cx: &mut TestAppContext) {
    let mut shown = Shown::at(1000., "run-10", cx);
    shown.resize(1000., 1200.);
    shown.receive(|detail| {
        detail.steps[0].said = Some("One line of many.\n\n".repeat(20));
        detail.steps[1].said = Some("Nothing to add.".into());
    });
    let height = |shown: &mut Shown| shown.place("workflow-picked-step").size.height;
    shown.click("workflow-step-first-setup");
    let cut = height(&mut shown);
    shown.click("workflow-result-fold");
    assert!(height(&mut shown) > cut + px(200.));
    // It stays open while the step goes on, and only there.
    shown.receive(|detail| detail.steps[0].said.as_mut().unwrap().push_str("Done."));
    assert!(height(&mut shown) > cut + px(200.));
    shown.click("workflow-step-second-setup");
    assert!(height(&mut shown) < cut && !shown.shows("workflow-result-fold"));
    shown.click("workflow-step-first-setup");
    assert_eq!(height(&mut shown), cut);
}

#[gpui_kit::test]
fn the_keyboard_comes_to_the_buttons_of_code_once_all_of_it_shows(cx: &mut TestAppContext) {
    let mut shown = Shown::at(1000., "run-10", cx);
    shown.resize(1000., 1200.);
    let long = "a line\n".repeat(60);
    shown.receive(|detail| detail.steps[0].said = Some(format!("```text\n{long}```")));
    shown.click("workflow-step-first-setup");
    let on_code = |shown: &mut Shown| {
        let tabs = (0..60).filter(|_| {
            shown.press("tab");
            let page = shown.page.clone();
            shown.cx.update(|window, cx| {
                let stop = page.read(cx).stops.focused(window, cx);
                stop.is_some_and(|(_, at)| at.size.height > px(600.))
            })
        });
        tabs.count()
    };
    assert_eq!(on_code(&mut shown), 0);
    shown.click("workflow-result-fold");
    assert!(on_code(&mut shown) >= 2);
}

/// What a step that waited for a review came to, as the server words it.
fn reviewed(review: &str) -> impl FnOnce(&mut WorkflowRunDetail) {
    let said = format!("Changes were requested. ann wrote:\n\n```text\n{review}\n```");
    move |detail| {
        // The user's own workflow.
        detail.run.workflow = "publish".into();
        detail.steps[0].said = Some(said);
    }
}

impl Shown<'_> {
    /// Whether the picked step's result shows a review as it reads.
    fn previews(&mut self) -> bool {
        self.page.read_with(self.cx, |page, cx| {
            let (_, said) = page.result.as_ref().unwrap();
            said.is_previewed(cx)
        })
    }

    /// Goes with Tab to the first button over the code of the picked step's
    /// result. `None` when there is none.
    fn go_to_code(&mut self) -> Option<()> {
        (0..60).find_map(|_| {
            self.press("tab");
            let page = self.page.clone();
            let focused = self
                .cx
                .update(|window, cx| page.read(cx).stops.focused(window, cx));
            let (_, at) = focused?;
            // The other stops are buttons.
            (at.size.width > px(400.)).then_some(())
        })
    }
}

#[gpui_kit::test]
fn a_review_reads_as_markdown_only_while_all_of_it_shows(cx: &mut TestAppContext) {
    let mut shown = Shown::at(1000., "run-10", cx);
    // All of the review fits, and the button under it with it.
    shown.resize(1000., 4000.);
    shown.receive(reviewed(&"- A line of the review.\n".repeat(60)));
    shown.click("workflow-step-first-setup");
    assert_eq!(shown.go_to_code(), None, "it is folded");

    shown.click("workflow-result-fold");
    assert!(!shown.previews(), "it opens as it was written");
    shown.go_to_code().unwrap();
    // Past the button that wraps its lines.
    shown.press("tab enter");
    assert!(shown.previews());
    shown.press("enter");
    assert!(!shown.previews());

    // Folded, it has no button that would go back, so it goes back itself.
    shown.press("enter");
    shown.click("workflow-result-fold");
    assert!(!shown.previews());
    assert_eq!(shown.go_to_code(), None);
}

#[gpui_kit::test]
fn a_short_review_stays_whole_when_it_reads_longer_than_it_is_written(cx: &mut TestAppContext) {
    let mut shown = Shown::at(1000., "run-10", cx);
    shown.resize(1000., 1200.);
    shown.receive(reviewed(&"# A\n".repeat(14)));
    shown.click("workflow-step-first-setup");
    let height = |shown: &mut Shown| shown.place("workflow-picked-step").size.height;
    let written = height(&mut shown);
    assert!(!shown.shows("workflow-result-fold"));

    shown.go_to_code().unwrap();
    shown.press("tab enter");
    assert!(height(&mut shown) > written + px(100.));
    assert!(!shown.shows("workflow-result-fold"));
    // The button that goes back is still there and has the focus.
    shown.press("enter");
    assert_eq!(height(&mut shown), written);
}

#[gpui_kit::test]
fn the_arrows_reach_every_step_and_follow_the_lines(cx: &mut TestAppContext) {
    let mut shown = Shown::at(1000., "run-10", cx);
    shown.click("workflow-step-second-implementation");
    assert!(shown.shows("workflow-picked-step"));
    shown.press("right right enter");
    assert_eq!(shown.picked().as_deref(), Some("comparison"));
    shown.press("left left left enter");
    assert_eq!(shown.picked().as_deref(), Some("first-setup"));
    // Down goes through them in the order of the plan, as in a list.
    for step in JOINED {
        shown.press("enter");
        if shown.picked().is_none() {
            shown.press("enter");
        }
        let picked = shown.picked().unwrap();
        assert_eq!(format!("workflow-step-{picked}"), step);
        shown.press("down");
    }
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
