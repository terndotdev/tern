//! Coordinators among the runs, and the open one with its workers.

use gpui_kit::{Bounds, Pixels, TestAppContext, px};
use jiff::Timestamp;
use tern_backend::{ConnectionStatus, CoordinationEvent};
use tern_core::RpcError;
use tern_protocol::coordination::{CoordinationGraph, CoordinationItem, CoordinationStatus};
use tern_scheduled::coordination::Coordination;
use tern_scheduled::testing::{
    self, ASKING, asking_graph, coordination, coordination_config, coordination_thread,
};
use tern_scheduled::workflows::Filter;
use tern_scheduled::workflows::state::Workflows;

use super::{Shown, WorkflowsPage, loaded};

const ASKING_ROW: &str = "workflow-graph-coordinator-1";
const WATCHING_ROW: &str = "workflow-graph-coordinator-2";
const DONE_ROW: &str = "workflow-graph-coordinator-3";
const TITLE: &str = "workflow-graph-title";

const COORDINATOR: &str = "workflow-thread-coordinator-1";
/// The workers of [`ASKING`], in their order. The last was started by the
/// third.
const WORKERS: [&str; 7] = [
    "workflow-thread-list-pages",
    "workflow-thread-old-idea",
    "workflow-thread-search-index",
    "workflow-thread-export-zones",
    "workflow-thread-package",
    "workflow-thread-translate",
    "workflow-thread-measure",
];

/// The page `width` wide on a server with runs and coordinators.
pub(super) fn beside_runs(width: f32, cx: &mut TestAppContext) -> Shown<'_> {
    on(width, loaded(), coordination(Timestamp::now()), cx)
}

fn on(
    width: f32,
    workflows: Option<Workflows>,
    coordination: Coordination,
    cx: &mut TestAppContext,
) -> Shown<'_> {
    let mut shown = Shown::new(width, None, cx);
    shown.fake.update(shown.cx, |fake, cx| {
        fake.workflows = workflows;
        fake.coordination = Some(coordination);
        cx.notify();
    });
    shown.resize(width, 900.);
    shown
}

/// A connected server without any runs.
fn no_runs() -> Option<Workflows> {
    let mut workflows = Workflows::default();
    workflows.status(&ConnectionStatus::Connected);
    let mut runs = testing::workflow_runs(Timestamp::now());
    runs.runs.clear();
    runs.questions.clear();
    workflows.receive(tern_backend::WorkflowEvent::Runs(Box::new(runs)));
    Some(workflows)
}

/// What a server says that has the coordinators in `graphs`.
fn said(graphs: Vec<CoordinationGraph>) -> CoordinationEvent {
    CoordinationEvent::Item(CoordinationItem::Snapshot {
        sequence: 1,
        graphs,
    })
}

impl Shown<'_> {
    fn coordinate(&mut self, change: impl FnOnce(&mut Coordination)) {
        self.fake.update(self.cx, |fake, cx| {
            change(fake.coordination.as_mut().unwrap());
            cx.notify();
        });
        self.draw();
    }

    pub(super) fn receive_graph(&mut self, graph: CoordinationGraph) {
        self.coordinate(|coordination| testing::receive_graph(coordination, graph));
    }

    /// The coordinators the list shows.
    fn coordinators(&mut self) -> [bool; 3] {
        [ASKING_ROW, WATCHING_ROW, DONE_ROW].map(|row| self.shows(row))
    }

    fn open_graph(&mut self) -> Option<String> {
        self.fake.read_with(self.cx, |fake, _| {
            let open = fake.coordination.as_ref()?.open_graph()?;
            Some(open.id().to_string())
        })
    }

    fn card(&mut self, selector: &'static str) -> Bounds<Pixels> {
        let bounds = self.cx.debug_bounds(selector);
        bounds.unwrap_or_else(|| panic!("no {selector}"))
    }
}

#[gpui_kit::test]
fn coordinators_are_listed_among_the_runs_under_the_same_filters(cx: &mut TestAppContext) {
    let mut shown = beside_runs(1000., cx);
    assert_eq!(shown.listed(), [1, 3]);
    assert_eq!(shown.coordinators(), [true, false, false]);
    shown.press("right");
    assert_eq!(shown.listed(), [2]);
    assert_eq!(shown.coordinators(), [false, true, false]);
    shown.press("right");
    assert_eq!(shown.coordinators(), [true, true, true]);
}

#[gpui_kit::test]
fn a_run_and_a_coordinator_open_in_each_others_place(cx: &mut TestAppContext) {
    let mut shown = beside_runs(1000., cx);
    shown.click("workflow-run-run-1");
    assert!(shown.shows("workflow-run-title"));
    shown.click(ASKING_ROW);
    assert_eq!(shown.open_graph().as_deref(), Some(ASKING));
    assert_eq!(shown.open_run(), None);
    assert!(shown.shows(TITLE) && !shown.shows("workflow-run-title"));
    // What its workers ask stands there in full.
    assert!(shown.shows("workflow-ask-ask-1") && shown.shows("workflow-ask-ask-2"));
    shown.click("workflow-run-run-1");
    assert_eq!(shown.open_graph(), None);
    assert!(!shown.shows(TITLE));
}

#[gpui_kit::test]
fn the_panel_has_what_the_threads_ask_and_what_went_wrong(cx: &mut TestAppContext) {
    let mut shown = beside_runs(1200., cx);
    shown.click(ASKING_ROW);
    assert!(shown.shows("workflow-ask-ask-1") && shown.shows("workflow-ask-ask-2"));
    shown.tab_to("workflow-ask-answer-ask-1");
    shown.press("enter");
    assert_eq!(shown.asked(), ["export-zones"]);
    shown.click(COORDINATOR);
    assert!(shown.shows("workflow-inspector"));
    shown.press_over(COORDINATOR, 0.);
    assert!(!shown.shows("workflow-inspector"));
    shown.toggle_panel();

    let mut graph = asking_graph(Timestamp::now());
    for thread in &mut graph.threads {
        thread.asks.clear();
    }
    shown.receive_graph(graph.clone());
    assert!(!shown.has_panel() && !shown.shows("workflow-inspector"));
    graph.threads[0].error = Some("The provider is not signed in.".into());
    shown.receive_graph(graph);
    assert!(shown.has_panel() && shown.shows("workflow-inspector"));
}

#[gpui_kit::test]
fn every_thread_opens_from_its_card(cx: &mut TestAppContext) {
    let mut shown = beside_runs(1200., cx);
    shown.click(ASKING_ROW);
    shown.coordinate(|coordination| {
        // Without the requests over them, all of the cards are in view.
        let mut graph = asking_graph(Timestamp::now());
        for thread in &mut graph.threads {
            thread.asks.clear();
        }
        testing::receive_graph(coordination, graph);
    });
    shown.resize(1200., 1400.);
    shown.click(COORDINATOR);
    for worker in WORKERS {
        shown.click(worker);
    }
    let ids = std::iter::once(COORDINATOR).chain(WORKERS);
    let ids: Vec<_> = ids
        .map(|id| id.trim_start_matches("workflow-thread-"))
        .collect();
    assert_eq!(shown.asked(), ids);
    // So does the thread that asks, from what it asks.
    shown.receive_graph(asking_graph(Timestamp::now()));
    shown.click("workflow-ask-answer-ask-1");
    shown.click("workflow-graph-thread");
    assert_eq!(shown.asked(), ["export-zones", ASKING]);
}

#[gpui_kit::test]
fn workers_stand_right_of_the_thread_that_started_them(cx: &mut TestAppContext) {
    let mut shown = beside_runs(1200., cx);
    shown.click(ASKING_ROW);
    let coordinator = shown.card(COORDINATOR);
    let cards = WORKERS.map(|worker| shown.card(worker));
    let (measure, workers) = cards.split_last().unwrap();
    for worker in workers {
        assert!(coordinator.right() < worker.left());
    }
    assert!(shown.card("workflow-thread-search-index").right() < measure.left());
}

#[gpui_kit::test]
fn workers_come_change_and_go_as_the_server_says(cx: &mut TestAppContext) {
    let now = Timestamp::now();
    let mut shown = on(1200., no_runs(), coordination(now), cx);
    shown.click(ASKING_ROW);
    let more = "workflow-thread-more";
    assert!(!shown.shows(more));

    // One more comes in its place, with nothing asked for.
    let mut graph = asking_graph(now);
    let came = coordination_thread("more", Some(ASKING), CoordinationStatus::Running, 0, now);
    graph.threads.push(came);
    shown.receive_graph(graph.clone());
    assert!(shown.shows(more));
    let coordinator = shown.card(COORDINATOR);
    assert!(coordinator.right() < shown.card(more).left());

    // The requests go once they are answered, and the list follows.
    for thread in &mut graph.threads {
        thread.asks.clear();
        thread.status = CoordinationStatus::Running;
    }
    shown.receive_graph(graph.clone());
    assert!(!shown.shows("workflow-ask-ask-1") && shown.shows(TITLE));
    assert!(!shown.shows(ASKING_ROW), "nothing there needs the user");
    shown.press("right");
    assert!(shown.shows(ASKING_ROW));

    // The archived one goes, and the coordinator without workers does.
    graph.threads.pop();
    shown.receive_graph(graph);
    assert!(!shown.shows(more) && shown.shows(TITLE));
    shown.coordinate(|coordination| testing::remove_graph(coordination, ASKING));
    assert_eq!(shown.open_graph(), None);
    assert!(!shown.shows(TITLE) && !shown.shows(ASKING_ROW));
}

#[gpui_kit::test]
fn the_keyboard_opens_a_coordinator_and_goes_along_its_lines(cx: &mut TestAppContext) {
    let mut shown = on(500., no_runs(), coordination(Timestamp::now()), cx);
    shown.press("down enter");
    assert_eq!(shown.open_graph().as_deref(), Some(ASKING));
    // It has the page to itself, and the arrows are on its threads.
    assert_eq!(shown.coordinators(), [false; 3]);
    shown.press("down down enter");
    assert_eq!(shown.asked(), ["list-pages"]);
    shown.press("end enter left enter left enter");
    assert_eq!(shown.asked(), ["measure", "search-index", ASKING]);
    shown.press("escape");
    assert_eq!(shown.coordinators(), [true, false, false]);
    assert!(shown.asked().is_empty());
    shown.press("escape");
    assert_eq!(shown.asked(), ["close"]);
}

#[gpui_kit::test]
fn a_finished_coordinator_says_how_many_workers_it_leaves_out(cx: &mut TestAppContext) {
    let mut shown = beside_runs(1200., cx);
    let left_out = "workflow-graph-older";
    shown.click(ASKING_ROW);
    assert!(!shown.shows(left_out));
    shown.click("workflow-filter-All");
    shown.click(DONE_ROW);
    assert!(shown.shows(left_out));
}

#[gpui_kit::test]
fn the_list_shows_once_the_runs_and_the_coordinators_came(cx: &mut TestAppContext) {
    let mut waiting = Coordination::default();
    waiting.config(&coordination_config(true));
    let mut shown = on(1000., loaded(), waiting, cx);
    assert!(shown.listed().is_empty() && !shown.shows("workflows-state"));
    let now = Timestamp::now();
    shown.coordinate(|coordination| coordination.receive(said(vec![asking_graph(now)])));
    assert_eq!(shown.listed(), [1, 3]);
    assert!(shown.shows(ASKING_ROW));
    let filter = shown.page.read_with(shown.cx, |page, _| page.filter);
    assert_eq!(filter, Some(Filter::NeedsYou));
}

#[gpui_kit::test]
fn the_page_says_why_there_are_no_coordinators(cx: &mut TestAppContext) {
    // A server that does not say has the runs alone.
    let mut older = Coordination::default();
    older.config(&coordination_config(false));
    let mut shown = on(1000., loaded(), older, cx);
    assert_eq!(shown.listed(), [1, 3]);
    assert!(!shown.shows("workflows-notice"));

    // One that failed to says so over the runs, and can be asked again.
    let refused = || CoordinationEvent::Failed(RpcError::Failed("The disk is full.".into()));
    shown.coordinate(|coordination| {
        *coordination = Coordination::default();
        coordination.config(&coordination_config(true));
        coordination.receive(refused());
    });
    assert!(shown.shows("workflows-notice") && !shown.listed().is_empty());
    shown.click("workflows-reload");
    assert_eq!(shown.asked(), ["reload"]);

    // Without runs it says so in their place, once.
    shown.fake.update(shown.cx, |fake, cx| {
        fake.workflows = no_runs();
        cx.notify();
    });
    shown.draw();
    assert!(shown.shows("workflows-state") && !shown.shows("workflows-notice"));
    shown.click("workflows-reload");
    assert_eq!(shown.asked(), ["reload"]);

    // With nothing on either side, there is nothing to ask again for.
    shown.coordinate(|coordination| coordination.receive(said(Vec::new())));
    assert!(shown.shows("workflows-state") && !shown.shows("workflows-reload"));

    // Those from before stay while the server is away.
    shown.coordinate(|coordination| *coordination = testing::coordination(Timestamp::now()));
    shown.page.update(shown.cx, WorkflowsPage::arrive);
    shown.draw();
    assert!(shown.shows(ASKING_ROW) && !shown.shows("workflows-notice"));
    let gone = ConnectionStatus::Disconnected("The network went.".into());
    shown.change(|workflows| workflows.status(&gone));
    shown.coordinate(|coordination| coordination.status(&gone));
    assert!(shown.shows(ASKING_ROW) && shown.shows("workflows-notice"));
}

/// Where the open coordinator and its threads were last drawn.
fn places(shown: &mut Shown) -> Vec<Bounds<Pixels>> {
    let parts = [TITLE, "workflow-ask-ask-1", "workflow-flow", COORDINATOR];
    let parts = parts.into_iter().chain(WORKERS);
    parts.map(|part| shown.card(part)).collect()
}

#[gpui_kit::test]
fn a_coordinator_is_in_its_place_in_the_first_frame_that_has_it(cx: &mut TestAppContext) {
    for width in [1200., 420.] {
        let mut shown = beside_runs(width, cx);
        let (page, fake) = (shown.page.clone(), shown.fake.clone());
        shown.cx.update(|window, cx| {
            fake.update(cx, |fake, _| {
                let coordination = fake.coordination.as_mut().unwrap();
                coordination.open(Some(tern_protocol::ids::ThreadId(ASKING.into())));
            });
            page.update(cx, WorkflowsPage::arrive);
            window.draw(cx).clear(cx);
        });
        let first = places(&mut shown);
        shown.draw();
        assert_eq!(first, places(&mut shown), "{width}");
        // It opens at the coordinator, and the flow stays in the page.
        let flow = shown.card("workflow-flow");
        let coordinator = shown.card(COORDINATOR);
        assert_eq!(coordinator.intersect(&flow), coordinator, "{width}");
        assert!(flow.right() <= px(width), "{width}");
    }
}
