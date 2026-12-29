//! The page's list in the app's sidebar.

use gpui_kit::component::Theme;
use gpui_kit::{ScrollDelta, ScrollEvent, point};
use tern_l10n::Locale;
use tern_ui::text::ChosenLocale;

use super::*;

/// The largest text the settings offer.
const LARGEST_TEXT: f32 = 20.;

const RUN: &str = "workflow-run-run-1";
const STEP: &str = "sidebar-step-thread-first-answer";

/// Runs on a server that keeps definitions, so that it has a library and
/// schedules too.
fn library() -> Workflows {
    testing::workflow_library(Timestamp::now())
}

impl<'a> Shown<'a> {
    /// The page `width` wide beside the app's sidebar.
    fn beside_sidebar(width: f32, workflows: Workflows, cx: &'a mut TestAppContext) -> Self {
        let mut shown = Self::new(width, Some(workflows), cx);
        shown.toggle_sidebar(width);
        shown
    }

    /// Shows the app's sidebar, or hides it, beside a page that is `width` wide
    /// then.
    fn toggle_sidebar(&mut self, width: f32) {
        self.fake.update(self.cx, |fake, cx| {
            fake.aside = !fake.aside;
            cx.notify();
        });
        self.resize(width, 900.);
    }

    /// Whether `selector` is on screen, with all of it in the sidebar.
    fn is_aside(&mut self, selector: &'static str) -> bool {
        let at = self.cx.debug_bounds(selector);
        at.is_some_and(|at| at.right() < px(SIDEBAR))
    }
}

#[gpui_kit::test]
fn the_list_is_in_the_sidebar_or_on_the_page_and_never_in_both(cx: &mut TestAppContext) {
    let mut shown = Shown::beside_sidebar(500., library(), cx);
    assert!(shown.is_aside(RUN) && shown.is_aside("workflow-launch"));
    // The page has room for what is open, however narrow it is.
    shown.click(RUN);
    assert!(shown.is_aside(RUN) && shown.shows("workflow-run-title"));
    assert_eq!(shown.place("workflow-flow").bottom(), px(900.));
    assert!(!shown.shows("workflow-run-back"));
    shown.press("escape");
    assert_eq!(shown.asked(), ["close"]);

    // Without the sidebar the run takes the list's place, until the user goes back.
    shown.toggle_sidebar(500.);
    assert!(!shown.shows(RUN) && shown.shows("workflow-run-back"));
    shown.press("escape");
    assert!(shown.shows(RUN) && !shown.is_aside(RUN) && shown.asked().is_empty());
    assert!(shown.shows(STEP));
    shown.toggle_sidebar(500.);
    assert!(shown.is_aside(RUN) && shown.is_aside(STEP));
}

#[gpui_kit::test]
fn the_library_opens_from_the_start_button_beside_the_list(cx: &mut TestAppContext) {
    const ENTRY: &str = "workflow-entry-compare-implementations";
    const DRAFT: &str = "Fix, then review";
    let mut shown = Shown::beside_sidebar(1000., library(), cx);
    shown.click("workflow-launch");
    let offered = menus::items(shown.cx);
    assert_eq!(offered.last().unwrap(), "Manage");
    shown.pick("Manage");
    assert_eq!(shown.asked(), ["definitions"]);
    assert!(shown.shows(ENTRY) && !shown.is_aside(ENTRY) && shown.is_aside(RUN));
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
    let mut shown = Shown::beside_sidebar(500., library(), cx);
    assert!(!shown.shows(SCHEDULE));
    shown.click(SCHEDULES);
    shown.click(SCHEDULE);
    assert!(shown.is_aside(SCHEDULE) && shown.is_aside(RUN));
    assert_eq!(shown.place("workflow-schedule").bottom(), px(900.));
    assert!(!shown.is_aside("workflow-schedule-edit") && !shown.shows("workflow-back"));
    // A run takes its place.
    shown.click(RUN);
    assert!(shown.shows("workflow-run-title") && !shown.shows("workflow-schedule"));
}

#[gpui_kit::test]
fn the_keys_go_from_the_page_through_the_runs_and_their_threads(cx: &mut TestAppContext) {
    let mut shown = Shown::beside_sidebar(700., loaded().unwrap(), cx);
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
fn the_keys_stay_with_the_page_when_the_sidebar_goes(cx: &mut TestAppContext) {
    let mut shown = Shown::beside_sidebar(1000., loaded().unwrap(), cx);
    shown.click(ENDED);
    shown.toggle_sidebar(1000.);
    shown.press("down enter");
    assert_eq!(shown.open_run().as_deref(), Some("run-1"));
    shown.press("escape");
    assert_eq!(shown.asked(), ["close"]);
}

#[gpui_kit::test]
fn a_thread_shows_the_step_it_works_for(cx: &mut TestAppContext) {
    let mut shown = Shown::beside_sidebar(700., loaded().unwrap(), cx);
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
    let mut shown = Shown::beside_sidebar(700., loaded().unwrap(), cx);
    shown.resize(700., 300.);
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

#[gpui_kit::test]
fn the_sidebar_says_why_there_is_nothing_and_the_page_does_not(cx: &mut TestAppContext) {
    let mut shown = Shown::beside_sidebar(700., Workflows::default(), cx);
    let gone = ConnectionStatus::Disconnected("The network went.".into());
    shown.change(|workflows| workflows.status(&gone));
    assert!(shown.is_aside("workflows-state"));
    // A run that cannot come says so where it would be.
    shown.change(|workflows| {
        let run = Some(WorkflowRunId("gone".into()));
        testing::open_workflow_run(workflows, run, Timestamp::now());
    });
    assert!(shown.shows("workflows-state") && !shown.is_aside("workflows-state"));

    shown.change(|workflows| *workflows = testing::workflows(Timestamp::now()));
    shown.change(|workflows| workflows.status(&gone));
    assert!(shown.is_aside("workflows-notice") && shown.is_aside(RUN));
}

#[gpui_kit::test]
fn the_narrowest_sidebar_has_room_with_the_largest_text(cx: &mut TestAppContext) {
    let mut shown = Shown::beside_sidebar(700., library(), cx);
    shown.resize(700., 1600.);
    shown.click(SCHEDULES);
    shown.click(ENDED);
    for locale in [Locale::English, Locale::Korean] {
        shown.cx.update(|_, cx| {
            cx.set_global(ChosenLocale(Some(locale)));
            Theme::update(cx, |theme| theme.font_size = px(LARGEST_TEXT));
        });
        shown.draw();
        for part in [
            "workflow-search",
            "workflow-launch",
            PROJECT,
            RUN,
            STEP,
            // At the end of its row, after when the run changed.
            "sidebar-run-threads-run-1",
            SCHEDULES,
            "workflow-schedule-nightly",
            ENDED,
            "workflow-run-run-4",
        ] {
            assert!(shown.is_aside(part), "{part} in {locale:?}");
        }
    }
}
