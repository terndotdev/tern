//! Finding something on the page's list.

use super::*;

const FIELD: &str = "workflow-search";
const NONE: &str = "workflows-no-match";
/// Says that the server may have others.
const SEARCHED: &str = "workflows-searched";
const SCHEDULE: &str = "workflow-schedule-nightly";

impl Shown<'_> {
    /// Types `words` in the field over the list.
    fn search(&mut self, words: &str) {
        self.click(FIELD);
        self.cx.simulate_input(words);
        self.draw();
    }

    fn query(&mut self) -> String {
        self.page
            .read_with(self.cx, |page, cx| page.search.read(cx).value().into())
    }
}

fn library() -> Workflows {
    let mut workflows = testing::workflow_library(Timestamp::now());
    let mut runs = testing::workflow_runs(Timestamp::now());
    runs.revision += 1;
    workflows.receive(WorkflowEvent::Runs(Box::new(runs)));
    workflows
}

#[gpui_kit::test]
fn a_search_shows_what_is_folded_and_then_puts_it_back(cx: &mut TestAppContext) {
    let mut shown = Shown::new(1000., Some(library()), cx);
    shown.click(PROJECT);
    assert!(shown.listed().is_empty());
    shown.search("INDEX");
    assert_eq!(shown.listed(), [1]);
    assert!(!shown.shows(SCHEDULES) && !shown.shows(ENDED));
    // Nothing folds meanwhile.
    shown.click(PROJECT);
    assert_eq!(shown.listed(), [1]);
    shown.click(FIELD);
    shown.press("escape");
    assert_eq!(shown.query(), "");
    assert!(shown.listed().is_empty() && shown.shows(SCHEDULES));
    // What ended is searched as well, and by the workflow it followed.
    shown.search("second library");
    assert_eq!(shown.listed(), [4]);
    assert!(!shown.shows(PROJECT));
    // The page goes only once there is nothing to put away.
    shown.press("escape");
    assert!(shown.asked().is_empty() && !shown.shows("workflow-run-run-4"));
    shown.press("escape");
    assert_eq!(shown.asked(), ["close"]);
}

#[gpui_kit::test]
fn a_search_finds_the_schedules_too(cx: &mut TestAppContext) {
    let mut shown = Shown::new(1000., Some(library()), cx);
    let title = shown.fake.read_with(shown.cx, |fake, _| {
        let mut triggers = fake.workflows.as_ref().unwrap().triggers().iter();
        let nightly = triggers.find(|trigger| trigger.trigger_id.0 == "nightly");
        nightly.unwrap().title.clone()
    });
    shown.search(&title);
    assert!(shown.shows(SCHEDULE) && shown.listed().is_empty());
    assert!(!shown.shows(NONE));
}

#[gpui_kit::test]
fn a_search_without_a_match_says_what_was_searched(cx: &mut TestAppContext) {
    let mut shown = Shown::new(1000., Some(library()), cx);
    shown.search("nowhere");
    assert!(shown.shows(NONE) && !shown.shows(SEARCHED));
    // This server has older runs than it sent.
    let mut shown = Shown::new(1000., loaded(), cx);
    shown.search("nowhere");
    assert!(shown.shows(NONE) && shown.shows(SEARCHED));
    assert!(shown.shows("workflows-older") && !shown.shows(ENDED));
    // With nothing there at all the page says that, whatever is typed.
    let mut shown = Shown::new(1000., Some(Workflows::default()), cx);
    shown.search("nowhere");
    assert!(!shown.shows(NONE));
}

#[gpui_kit::test]
fn the_keys_go_from_the_search_to_the_first_match(cx: &mut TestAppContext) {
    let mut shown = Shown::new(1000., Some(library()), cx);
    shown.search("settings");
    shown.press("down enter");
    assert_eq!(shown.open_run().as_deref(), Some("run-3"));
    // The list goes on by itself from there.
    assert_eq!(shown.query(), "settings");
    shown.press("escape");
    assert_eq!(shown.asked(), ["close"]);
}

#[gpui_kit::test]
fn a_run_from_elsewhere_shows_whatever_was_searched(cx: &mut TestAppContext) {
    let mut shown = Shown::new(1000., Some(library()), cx);
    shown.search("index");
    shown.change(|workflows| {
        let run = Some(WorkflowRunId("run-4".into()));
        testing::open_workflow_run(workflows, run, Timestamp::now());
    });
    // One that was only opened leaves the search alone.
    assert_eq!(shown.listed(), [1]);
    shown.page.update(shown.cx, WorkflowsPage::arrive);
    shown.draw();
    assert_eq!(shown.query(), "");
    assert!(shown.listed().contains(&4));
}

#[gpui_kit::test]
fn a_search_goes_with_the_list(cx: &mut TestAppContext) {
    let mut shown = Shown::new(1000., Some(library()), cx);
    shown.search("index");
    shown.fake.update(shown.cx, |fake, cx| {
        fake.list = ListPlace::Sidebar;
        cx.notify();
    });
    shown.resize(1000., 900.);
    assert_eq!(shown.listed(), [1]);
    assert!(shown.place(FIELD).right() < px(SIDEBAR));
}
