//! The steps of the open run as a flow.

use gpui_kit::{
    Bounds, Modifiers, MouseButton, Pixels, Point, ScrollDelta, ScrollEvent, TestAppContext, point,
    px, size,
};
use jiff::Timestamp;
use tern_backend::{ConnectionStatus, WorkflowEvent};
use tern_protocol::ids::WorkflowRunId;
use tern_protocol::workflow::{WorkflowRunDetail, WorkflowStepStatus};
use tern_scheduled::testing;
use tern_scheduled::workflows::state::Workflows;

use super::Shown;

mod map;

const JOINED: [&str; 7] = [
    "workflow-step-first-setup",
    "workflow-step-second-setup",
    "workflow-step-first-implementation",
    "workflow-step-second-implementation",
    "workflow-step-first-checks",
    "workflow-step-second-checks",
    "workflow-step-comparison",
];

/// What of a flow shows.
const FRAME: &str = "workflow-flow-steps";

impl Shown<'_> {
    /// Turns the wheel over the middle of the flow's frame, by as many pixels.
    fn turn_wheel(&mut self, x: f32, y: f32, modifiers: Modifiers) {
        let position = self.place(FRAME).center();
        self.cx.simulate_event(ScrollEvent {
            position,
            delta: ScrollDelta::Pixels(point(px(x), px(y))),
            modifiers,
            ..Default::default()
        });
        self.draw();
    }

    pub(super) fn place(&mut self, selector: &'static str) -> Bounds<Pixels> {
        let bounds = self.cx.debug_bounds(selector);
        bounds.unwrap_or_else(|| panic!("no {selector}"))
    }

    /// Presses what the flow is on over the card `step`, and lets go of it as
    /// much further right.
    pub(super) fn press_over(&mut self, step: &'static str, right: f32) {
        let card = self.place(step);
        let start = point(card.center().x, card.top() - px(8.));
        let to = start + point(px(right), px(0.));
        let (left, no_keys) = (MouseButton::Left, Modifiers::default());
        self.cx.simulate_mouse_down(start, left, no_keys);
        self.cx.simulate_mouse_move(to, left, no_keys);
        self.cx.simulate_mouse_up(to, left, no_keys);
        self.draw();
    }

    /// Where the steps of [`JOINED`] are in the flow, and how large.
    fn places(&mut self) -> [Bounds<Pixels>; 7] {
        let flow = self.place("workflow-flow").origin;
        JOINED.map(|step| {
            let step = self.place(step);
            Bounds::new(point(step.left() - flow.x, step.top() - flow.y), step.size)
        })
    }

    /// Whether all of `selector` shows in the frame of the flow, and that in
    /// the window.
    fn in_view(&mut self, selector: &'static str) -> bool {
        let window = self.cx.update(|window, _| window.viewport_size());
        let window = Bounds::new(point(px(0.), px(0.)), window);
        let shows = self.place(FRAME).intersect(&window);
        let place = self.place(selector);
        place.intersect(&shows) == place
    }

    /// Has the keys on `step` of the open run, which is picked.
    fn arrive_at(&mut self, step: &str) {
        self.change(|workflows| workflows.pick_step(Some(step.into())));
        self.page.update(self.cx, super::WorkflowsPage::arrive);
        self.draw();
    }

    /// Takes in what the server sends of the open run after `change`.
    pub(super) fn receive(&mut self, change: impl FnOnce(&mut WorkflowRunDetail)) {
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
fn the_steps_of_a_flow_are_large_enough_to_read_at_any_size_of_the_page(cx: &mut TestAppContext) {
    let mut shown = Shown::at(1600., "run-10", cx);
    shown.resize(1600., 900.);
    let full = shown.places();
    assert_eq!(full[0].size, size(px(200.), px(86.)));
    assert!(JOINED.iter().all(|step| shown.in_view(step)));
    // All of it shows, so there is nothing to zoom.
    assert!(!shown.shows("workflow-zoom-in"));

    for (width, height) in [
        (1000., 900.),
        (800., 900.),
        // The run is alone on the page from here on.
        (420., 900.),
        (200., 900.),
        // Low pages count too.
        (1600., 260.),
        (420., 200.),
    ] {
        shown.resize(width, height);
        for step in shown.places() {
            assert!(step.size.width >= px(180.), "{width} by {height}: {step:?}");
        }
        // It has all of the page under the heading, but for the zoom's strip.
        let (flow, frame) = (shown.place("workflow-flow"), shown.place(FRAME));
        let start = shown.place("workflow-heading").bottom_left();
        let page = Bounds::from_corners(start, point(px(width), px(height)));
        assert_eq!(flow, page, "{width} by {height}");
        assert_eq!((frame.origin, frame.size.width), (start, flow.size.width));
        assert!(flow.bottom() - frame.bottom() <= px(37.));
        assert!(shown.shows("workflow-zoom-in"), "{width} by {height}");
    }

    // It grows back with the page.
    shown.resize(1600., 900.);
    assert_eq!(shown.places(), full);
}

#[gpui_kit::test]
fn a_flow_zooms_with_its_buttons_and_nothing_around_it_moves(cx: &mut TestAppContext) {
    let mut shown = Shown::at(1000., "run-10", cx);
    shown.resize(1000., 900.);
    const STAYS: [&str; 4] = [
        "workflow-flow",
        "workflow-zoom-whole",
        "workflow-zoom-out",
        "workflow-zoom-in",
    ];
    let before = STAYS.map(|part| shown.place(part));
    let width = |shown: &mut Shown| shown.places()[0].size.width;
    assert_eq!(width(&mut shown), px(200.));

    shown.click("workflow-zoom-whole");
    assert!(JOINED.iter().all(|step| shown.in_view(step)));
    assert!(width(&mut shown) < px(180.));
    // What is in a card shrinks with it.
    let card = shown.place("workflow-step-first-implementation");
    let button = shown.place("workflow-step-thread-first-implementation");
    assert_eq!(button.intersect(&card), button);

    shown.click("workflow-zoom-reset");
    assert_eq!(width(&mut shown), px(200.));
    for larger in [250., 300., 400., 400.] {
        shown.click("workflow-zoom-in");
        assert_eq!(width(&mut shown), px(larger));
        assert_eq!(STAYS.map(|part| shown.place(part)), before);
    }
    for smaller in [300., 250., 200., 150., 100., 50., 50.] {
        shown.click("workflow-zoom-out");
        assert_eq!(width(&mut shown), px(smaller));
        assert_eq!(STAYS.map(|part| shown.place(part)), before);
    }

    // Another run opens as large as any does.
    shown.change(|workflows| {
        let run = Some(WorkflowRunId("run-11".into()));
        testing::open_workflow_run(workflows, run, Timestamp::now());
    });
    let step = shown.place("workflow-step-review");
    assert_eq!(step.size.width, px(200.));
}

#[gpui_kit::test]
fn the_keyboard_zooms_a_flow_and_goes_on_from_the_button(cx: &mut TestAppContext) {
    let mut shown = Shown::at(1000., "run-10", cx);
    shown.resize(1000., 900.);
    shown.tab_to("workflow-zoom-in");
    shown.press("enter enter");
    assert_eq!(shown.places()[0].size.width, px(300.));
}

#[gpui_kit::test]
fn a_drag_moves_a_flow_and_picks_nothing(cx: &mut TestAppContext) {
    let mut shown = Shown::at(1000., "run-10", cx);
    shown.resize(1000., 900.);
    let step = "workflow-step-first-implementation";
    let before = shown.place(step);
    let left = MouseButton::Left;
    let start = before.center();
    let no_keys = Modifiers::default();

    // It moves with the pointer, also past the frame.
    shown.cx.simulate_mouse_down(start, left, no_keys);
    shown.draw();
    let above = point(start.x + px(60.), px(1.));
    for to in [point(start.x + px(30.), start.y), above] {
        shown.cx.simulate_mouse_move(to, left, no_keys);
        shown.draw();
    }
    assert_eq!(shown.place(step).left(), before.left() + px(60.));
    shown.cx.simulate_mouse_up(above, left, no_keys);
    shown.draw();
    shown.cx.simulate_mouse_move(start, None, no_keys);
    shown.draw();
    assert_eq!(shown.place(step).left(), before.left() + px(60.));

    // Let go of over the step where it began, it does not pick that either.
    let start = shown.place(step).center();
    let to = start - point(px(40.), px(0.));
    shown.cx.simulate_mouse_down(start, left, no_keys);
    shown.draw();
    shown.cx.simulate_mouse_move(to, left, no_keys);
    shown.draw();
    shown.cx.simulate_mouse_up(to, left, no_keys);
    shown.draw();
    assert_eq!(shown.place(step).left(), before.left() + px(20.));
    assert_eq!(shown.picked(), None);

    // A press that hardly moves picks.
    let start = shown.place(step).center();
    let to = start + point(px(2.), px(1.));
    shown.cx.simulate_mouse_down(start, left, no_keys);
    shown.draw();
    shown.cx.simulate_mouse_move(to, left, no_keys);
    shown.draw();
    shown.cx.simulate_mouse_up(to, left, no_keys);
    shown.draw();
    assert_eq!(shown.picked().as_deref(), Some("first-implementation"));
}

#[gpui_kit::test]
fn the_wheel_moves_a_flow_and_nothing_around_it(cx: &mut TestAppContext) {
    let mut shown = Shown::at(1000., "run-10", cx);
    // Too low for both rows of the flow.
    shown.resize(1000., 260.);
    shown.arrive_at("first-setup");
    let scrolled = |shown: &mut Shown| {
        let flow = shown.place(JOINED[0]).origin - shown.place(FRAME).origin;
        (flow, shown.place("workflow-heading"))
    };
    let (flow, page) = scrolled(&mut shown);

    shown.turn_wheel(-60., 0., Modifiers::default());
    let across = scrolled(&mut shown);
    assert_eq!(across.0, flow - point(px(60.), px(0.)));
    assert_eq!(across.1, page);

    shown.turn_wheel(0., -30., Modifiers::default());
    let down = scrolled(&mut shown);
    assert_eq!(down.0, across.0 - point(px(0.), px(30.)));
    assert_eq!(down.1, page);
    shown.turn_wheel(0., -2000., Modifiers::default());
    let end = scrolled(&mut shown);
    assert_eq!(end.1, page);
    // The flow is at its end.
    shown.turn_wheel(0., -20., Modifiers::default());
    assert_eq!(scrolled(&mut shown), end);
}

#[gpui_kit::test]
fn control_and_the_wheel_zoom_a_flow_at_the_pointer(cx: &mut TestAppContext) {
    let mut shown = Shown::at(1000., "run-10", cx);
    shown.resize(1000., 900.);
    let step = "workflow-step-first-implementation";
    let before = shown.place(step);
    let pointer = shown.place(FRAME).center();
    let share = |step: Bounds<Pixels>| (pointer.x - step.left()) / step.size.width;
    shown.turn_wheel(0., 25., Modifiers::control());
    let after = shown.place(step);
    assert!(after.size.width > before.size.width + px(40.));
    // What was under the pointer still is.
    assert!((share(after) - share(before)).abs() < 0.02);

    // A flow that shows whole takes no zoom.
    shown.resize(1600., 900.);
    let full = shown.places();
    shown.turn_wheel(0., 25., Modifiers::control());
    assert_eq!(shown.places(), full);
}

#[gpui_kit::test]
fn the_keyboard_brings_each_step_into_the_frame(cx: &mut TestAppContext) {
    let mut shown = Shown::at(1000., "run-10", cx);
    shown.resize(1000., 320.);
    shown.arrive_at("first-setup");
    for step in JOINED {
        assert!(shown.in_view(step), "{step}");
        shown.press("down");
    }
    assert!(!shown.in_view("workflow-step-first-setup"));
    shown.press("left left left");
    assert!(shown.in_view("workflow-step-first-setup"));
    shown.press("right right right");
    assert!(shown.in_view("workflow-step-comparison"));
}

#[gpui_kit::test]
fn a_run_opens_at_the_step_that_it_is_at(cx: &mut TestAppContext) {
    let mut shown = Shown::at(800., "run-13", cx);
    shown.resize(800., 900.);
    // Two workers are at work, past the step that split the work.
    assert!(shown.in_view("workflow-step-worker-2"));

    // A step that comes under way does not take the flow from the user.
    let mut shown = Shown::at(800., "run-11", cx);
    shown.resize(800., 900.);
    let before = shown.place("workflow-step-implement");
    shown.receive(|detail| detail.run.current_steps = vec!["decide".into()]);
    assert_eq!(shown.place("workflow-step-implement"), before);
    assert!(!shown.in_view("workflow-step-decide"));

    // One that is picked comes in, where a page of its own leads to it.
    shown.change(|workflows| workflows.pick_step(Some("decide".into())));
    assert!(shown.in_view("workflow-step-decide"));
}

#[gpui_kit::test]
fn steps_stay_where_they_are_while_the_run_goes_on(cx: &mut TestAppContext) {
    let mut shown = Shown::at(1100., "run-10", cx);
    shown.resize(1100., 900.);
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
    // The line that says so takes some of the page's height.
    let across = |step: Bounds<Pixels>| (step.left(), step.size);
    assert_eq!(shown.places().map(across), before.map(across));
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
    let step = "workflow-step-second-setup";
    assert!(!shown.in_view(step));
    shown.arrive_at("second-setup");
    assert!(shown.in_view(step) && shown.shows("workflow-picked-step"));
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
fn a_press_on_a_step_shows_it_in_the_panel_and_one_beside_lets_go(cx: &mut TestAppContext) {
    let step = "workflow-step-first-implementation";
    let picked = "workflow-picked-step";
    let mut shown = Shown::at(1200., "run-10", cx);
    shown.resize(1200., 900.);
    assert!(!shown.shows("workflow-inspector"), "the run asks nothing");
    shown.click(step);
    assert!(shown.shows(picked));

    // Out of sight, it stays picked, and the next press has it back.
    shown.toggle_panel();
    assert!(!shown.shows(picked));
    shown.click(step);
    assert!(shown.shows(picked));
    shown.click("workflow-part-overview");
    assert!(!shown.shows(picked));
    shown.click(step);
    assert!(shown.shows(picked));
    assert_eq!(shown.picked().as_deref(), Some("first-implementation"));
    shown.click(step);
    assert!(!shown.shows(picked));
    assert_eq!(shown.picked(), None);

    // Beside the steps, the panel goes too, but not for a drag, the map or the
    // zoom, which a flow that shows whole has not.
    for (width, others) in [
        (1000., &["workflow-flow-map", "workflow-zoom-in"][..]),
        (1600., &[]),
    ] {
        shown.resize(width, 900.);
        shown.click(step);
        shown.press_over(step, 30.);
        others.iter().for_each(|other| shown.click(other));
        assert!(shown.shows(picked), "{width}");
        shown.press_over(step, 2.);
        assert!(!shown.shows("workflow-inspector"), "{width}");
        assert_eq!(shown.picked(), None);
    }
}

#[gpui_kit::test]
fn what_there_is_to_say_takes_the_place_of_a_flow_that_is_not_there(cx: &mut TestAppContext) {
    let mut shown = Shown::at(1000., "run-404", cx);
    assert!(shown.shows("workflow-run-failure") && !shown.shows("workflow-flow"));

    let mut shown = Shown::at(1000., "run-10", cx);
    assert!(shown.has_panel());
    shown.receive(|detail| {
        detail.plan = None;
        detail.steps.clear();
    });
    assert!(!shown.has_panel());
    let start = shown.place("workflow-heading").bottom_left();
    let page = Bounds::from_corners(start, point(px(1000.), px(500.)));
    assert_eq!(shown.place("workflow-inspector"), page);
}

#[gpui_kit::test]
fn all_of_what_a_step_said_opens_in_its_box(cx: &mut TestAppContext) {
    let mut shown = Shown::at(1600., "run-10", cx);
    shown.resize(1600., 1200.);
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
    let mut shown = Shown::at(1600., "run-10", cx);
    shown.resize(1600., 1200.);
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
            (at.size.width > px(300.)).then_some(())
        })
    }
}

#[gpui_kit::test]
fn a_review_reads_as_markdown_only_while_all_of_it_shows(cx: &mut TestAppContext) {
    let mut shown = Shown::at(1600., "run-10", cx);
    // All of the review fits, and the button under it with it.
    shown.resize(1600., 4000.);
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
    let mut shown = Shown::at(1600., "run-10", cx);
    shown.resize(1600., 1200.);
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
