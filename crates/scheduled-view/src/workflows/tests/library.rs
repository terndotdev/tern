//! The library under the pointer and the keyboard.

use tern_protocol::workflow::{WorkflowErrorReason, WorkflowRequestError};
use tern_scheduled::workflows::state::library::Side;

use super::*;

const DRAFT: &str = "workflow-entry-custom/fix-and-review";
const CHANGED: &str = "workflow-entry-custom/nightly-check";
const COMPARE: &str = "workflow-entry-compare-implementations";

impl<'a> Shown<'a> {
    /// The library in a page `width` wide.
    pub(super) fn library(width: f32, cx: &'a mut TestAppContext) -> Self {
        let workflows = testing::workflow_library(Timestamp::now());
        let mut shown = Self::new(width, Some(workflows), cx);
        shown
            .fake
            .update(shown.cx, |fake, _| fake.list = ListPlace::Sidebar);
        // Tall, so that all of a workflow is in view.
        shown.resize(width, 1600.);
        shown.manage();
        shown
    }

    pub(super) fn open_entry(&mut self) -> Option<String> {
        self.fake.read_with(self.cx, |fake, _| {
            let library = fake.workflows.as_ref()?.library()?;
            Some(library.open()?.workflow().to_owned())
        })
    }

    /// The step picked in the open workflow, and which content shows.
    fn reads(&mut self) -> (Option<String>, Side) {
        self.fake.read_with(self.cx, |fake, _| {
            let library = fake.workflows.as_ref().unwrap().library().unwrap();
            let open = library.open().unwrap();
            (open.step().map(str::to_owned), open.side())
        })
    }

    /// Carries out the last command as the server would.
    fn carried_out(&mut self) {
        let command = self.fake.read_with(self.cx, |fake, _| {
            let (command, _) = fake.sent.last().expect("nothing was sent");
            *command
        });
        self.change(|workflows| {
            testing::take_definition_command(workflows, command, Timestamp::now());
        });
    }
}

#[gpui_kit::test]
fn a_server_without_definitions_has_no_library(cx: &mut TestAppContext) {
    let mut shown = Shown::library(1100., cx);
    assert!(shown.shows("workflow-library"));
    // The definitions are asked for as it opens, for a file edited by hand.
    assert_eq!(shown.asked(), ["definitions"]);
    // The server the page goes on to is an older one.
    shown.change(|workflows| testing::keep_definitions(workflows, false));
    assert!(!shown.shows("workflow-library"));
    assert!(!shown.shows("workflow-launch"));
}

#[gpui_kit::test]
fn the_panel_has_what_a_workflow_asks_and_what_else_there_is_to_know(cx: &mut TestAppContext) {
    let mut shown = Shown::library(1100., cx);
    shown.click(COMPARE);
    assert!(!shown.shows("workflow-inspector"), "tern's own ask nothing");
    shown.click(DRAFT);
    assert!(shown.shows("workflow-approval") && !shown.shows("workflow-json"));
    shown.click("workflow-part-overview");
    shown.click("workflow-json");
    assert!(shown.shows("workflow-whole") && !shown.shows("workflow-approval"));

    // Another one starts with what it asks of the user.
    shown.click(CHANGED);
    assert!(shown.shows("workflow-approval") && !shown.shows("workflow-json"));
    shown.press_over("workflow-step-review", 0.);
    assert!(!shown.shows("workflow-inspector"));
    shown.toggle_panel();
    shown.click(COMPARE);
    assert!(!shown.shows("workflow-part-asks") && shown.shows("workflow-part-overview"));
    shown.click(SCHEDULES);
    shown.click("workflow-schedule-nightly");
    assert!(!shown.shows("workflow-inspector"));
}

#[gpui_kit::test]
fn a_draft_is_read_then_approved(cx: &mut TestAppContext) {
    let mut shown = Shown::library(1100., cx);
    shown.click(DRAFT);
    assert!(shown.shows("workflow-approval") && shown.shows("workflow-flow"));
    shown.click("workflow-step-fix");
    assert!(shown.shows("workflow-picked-step") && !shown.shows("workflow-approval"));

    // What waits for the user is a press away.
    shown.click("workflow-part-asks");
    shown.click("workflow-approve");
    let sent = shown.sent();
    let [Command::Approve(input)] = &sent[..] else {
        panic!("{sent:?}")
    };
    assert_eq!(input.name, "fix-and-review");
    // It is not sent twice.
    shown.click("workflow-approve");
    assert_eq!(shown.sent().len(), 1);
    shown.carried_out();
    assert!(!shown.shows("workflow-approval"));
    assert!(shown.shows("workflow-flow"));
}

#[gpui_kit::test]
fn a_stale_approval_leads_to_the_latest_content(cx: &mut TestAppContext) {
    let mut shown = Shown::library(1100., cx);
    shown.click(DRAFT);
    shown.click("workflow-approve");
    shown.answered(Err(Failure::Refused(WorkflowRequestError {
        reason: WorkflowErrorReason::Stale,
        message: "The definition was changed since you read it.".into(),
        decision: None,
    })));
    assert!(shown.shows("workflow-outdated"));
    assert!(!shown.shows("workflow-approve"));
    assert!(
        !shown.shows("workflow-dismiss-0"),
        "one card says why, not two"
    );
    shown.click("workflow-latest");
    assert!(!shown.shows("workflow-outdated") && !shown.shows("workflow-dismiss-0"));
    assert!(shown.shows("workflow-approve"));
}

#[gpui_kit::test]
fn the_approved_version_shows_beside_a_change_without_a_way_to_approve_it(cx: &mut TestAppContext) {
    let mut shown = Shown::library(1100., cx);
    shown.click(CHANGED);
    assert!(shown.shows("workflow-approve"));
    shown.click("workflow-step-review");
    shown.click("workflow-side-approved");
    assert_eq!(shown.reads(), (Some("review".into()), Side::Approved));
    assert!(!shown.shows("workflow-approve"));
}

#[gpui_kit::test]
fn a_definition_is_deleted_once_the_user_confirms(cx: &mut TestAppContext) {
    let mut shown = Shown::library(1100., cx);
    shown.click(CHANGED);
    shown.click("workflow-delete");
    assert_eq!(shown.sent(), []);
    shown.press("enter");
    let sent = shown.sent();
    assert!(
        matches!(&sent[..], [Command::RemoveDefinition(definition)] if definition.name == "nightly-check"),
        "{sent:?}"
    );
    shown.carried_out();
    assert_eq!(shown.open_entry(), None);
    assert!(!shown.shows(CHANGED));
    // tern's own cannot be deleted.
    shown.click(COMPARE);
    assert!(shown.shows("workflow-flow"));
    assert!(!shown.shows("workflow-delete") && !shown.shows("workflow-approval"));
}

#[gpui_kit::test]
fn a_definition_is_not_deleted_on_a_server_that_came_on_screen_meanwhile(cx: &mut TestAppContext) {
    let mut shown = Shown::library(1100., cx);
    shown.click(CHANGED);
    shown.click("workflow-delete");
    shown.switch_server();
    shown.press("enter");
    assert_eq!(shown.sent(), []);
    // That one has a definition of the same name, which goes when it is asked
    // about.
    shown.click(CHANGED);
    shown.click("workflow-delete");
    shown.press("enter");
    assert!(matches!(shown.sent()[..], [Command::RemoveDefinition(_)]));
}

#[gpui_kit::test]
fn the_keys_go_through_the_list_and_along_the_flow(cx: &mut TestAppContext) {
    let mut shown = Shown::library(1100., cx);
    shown.press("down enter");
    assert_eq!(shown.open_entry().as_deref(), Some("custom/fix-and-review"));
    shown.press("down enter");
    assert_eq!(shown.open_entry().as_deref(), Some("custom/nightly-check"));
    shown.click("workflow-step-fix");
    shown.press("right enter");
    assert_eq!(shown.reads().0.as_deref(), Some("changes"));
    shown.press("left enter");
    assert_eq!(shown.reads().0.as_deref(), Some("fix"));
}

#[gpui_kit::test]
fn a_narrow_page_goes_back_from_the_workflow_to_the_list(cx: &mut TestAppContext) {
    let mut shown = Shown::library(500., cx);
    shown.asked();
    shown.click(DRAFT);
    assert!(!shown.shows("workflow-library"));
    shown.press("escape");
    assert!(shown.shows("workflow-library"));
    assert_eq!(shown.open_entry(), None);
    // Then to the runs, and out of the page.
    shown.press("escape");
    assert!(!shown.shows("workflow-library"));
    assert_eq!(shown.asked(), [""; 0]);
    shown.press("escape");
    assert_eq!(shown.asked(), ["close"]);
}

#[gpui_kit::test]
fn a_run_opened_elsewhere_shows_in_place_of_the_library(cx: &mut TestAppContext) {
    let mut shown = Shown::library(1100., cx);
    let run = Some(WorkflowRunId("run-1".into()));
    shown.change(|workflows| testing::open_workflow_run(workflows, run, Timestamp::now()));
    shown.page.update(shown.cx, WorkflowsPage::arrive);
    shown.draw();
    assert!(!shown.shows("workflow-library"));
    assert!(shown.shows("workflow-run-run-1"));
}
