//! The heading of what is open, which is as high whatever is in it.

use gpui_kit::{TestAppContext, px};
use jiff::Timestamp;
use tern_backend::WorkflowEvent;
use tern_scheduled::testing::{self, asking_graph};

use super::Shown;
use super::coordination::beside_runs;

const LONG: &str = "Read the list a page at a time, sort it by when each entry last changed, \
    and keep the place of the reader\nwhile more of it comes in";

impl Shown<'_> {
    /// Checks the heading and that it has all of its `parts`, on a wide page, on
    /// narrower ones and in place of the list.
    fn keeps_heading(&mut self, parts: &[&'static str]) {
        for width in [1440., 1000., 740., 420.] {
            self.resize(width, 900.);
            let heading = self.place("workflow-heading");
            assert_eq!(heading.size.height, px(81.), "{width}");
            for part in parts {
                let place = self.place(part);
                assert!(place.size.width > px(0.), "{part} in {width}");
                assert_eq!(place.intersect(&heading), place, "{part} in {width}");
            }
        }
        self.resize(1440., 900.);
    }
}

#[gpui_kit::test]
fn a_workflow_keeps_it_with_and_without_two_versions(cx: &mut TestAppContext) {
    let mut shown = Shown::library(1440., cx);
    let parts = [
        "workflow-definition-title",
        "workflow-side-draft",
        "workflow-side-approved",
    ];
    shown.click("workflow-entry-compare-implementations");
    assert!(!shown.shows(parts[1]));
    shown.keeps_heading(&parts[..1]);

    let mut definitions = testing::workflow_definitions(Timestamp::now());
    definitions.revision += 1;
    for definition in &mut definitions.definitions {
        definition.title = Some(LONG.into());
    }
    let definitions = WorkflowEvent::Definitions(Box::new(definitions));
    shown.change(|workflows| workflows.receive(definitions));
    shown.click("workflow-entry-custom/nightly-check");
    shown.keeps_heading(&parts);
}

#[gpui_kit::test]
fn a_run_and_a_coordinator_keep_it_with_a_long_title(cx: &mut TestAppContext) {
    let mut shown = Shown::at(1440., "run-10", cx);
    let run = ["workflow-run-title", "workflow-run-workflow"];
    shown.keeps_heading(&run);
    shown.receive(|detail| detail.run.title = LONG.into());
    shown.keeps_heading(&run);

    let mut shown = beside_runs(1440., cx);
    shown.click("workflow-graph-coordinator-1");
    let mut graph = asking_graph(Timestamp::now());
    graph.threads[0].title = LONG.into();
    graph.older = 12;
    shown.receive_graph(graph);
    shown.keeps_heading(&[
        "workflow-graph-title",
        "workflow-graph-facts",
        "workflow-graph-older",
    ]);
}
