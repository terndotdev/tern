//! The schedules under the pointer and the keyboard.

use tern_protocol::scheduled_task::Schedule;
use tern_protocol::workflow::{
    WorkflowErrorReason, WorkflowRequestError, WorkflowTriggerSaveInput,
};

use super::launcher::{choices, offer, project};
use super::*;

const NIGHTLY: &str = "workflow-schedule-nightly";
const ANSWERS: &str = "workflow-schedule-answers";
const NOTES: &str = "workflow-schedule-notes";
const REPORT: &str = "workflow-schedule-report";

impl<'a> Shown<'a> {
    /// The schedules in a page `width` wide.
    fn schedules(width: f32, cx: &'a mut TestAppContext) -> Self {
        let mut choices = choices();
        // The one the schedules are of.
        choices.projects.push(project(testing::PROJECT));
        cx.update(|cx| offer(choices, cx));
        let mut shown = Self::library(width, cx);
        shown.click("workflow-section-schedules");
        shown.asked();
        shown
    }

    /// The names of the schedules, and whether each is on.
    fn kept(&mut self) -> Vec<(String, bool)> {
        self.fake.read_with(self.cx, |fake, _| {
            let triggers = fake.workflows.as_ref().unwrap().triggers().iter();
            let kept = triggers.map(|trigger| (trigger.title.clone(), trigger.enabled));
            kept.collect()
        })
    }

    fn saved(&mut self) -> Vec<WorkflowTriggerSaveInput> {
        self.fake.read_with(self.cx, |fake, _| {
            let sent = fake.carried_out.iter();
            let saves = sent.map(|command| match command {
                Command::SaveTrigger(save) => save.clone(),
                other => panic!("{other:?}"),
            });
            saves.collect()
        })
    }

    /// Carries out the last command as the server would.
    fn takes_schedule(&mut self) {
        let command = self.fake.read_with(self.cx, |fake, _| {
            let (command, _) = fake.sent.last().expect("nothing was sent");
            *command
        });
        self.change(|workflows| {
            testing::take_schedule_command(workflows, command, Timestamp::now());
        });
    }
}

#[gpui_kit::test]
fn a_schedule_is_made_from_the_workflow_it_starts(cx: &mut TestAppContext) {
    let mut shown = Shown::schedules(1100., cx);
    shown.click("workflow-section-library");
    shown.click("workflow-entry-custom/release-notes");
    shown.click("workflow-schedule");
    shown.write("What changed today");
    shown
        .fake
        .update(shown.cx, |fake, _| fake.fails = Some(Failure::Unanswered));
    shown.click("launcher-send");
    shown.wait();
    assert!(shown.is_open());
    shown.click("launcher-send");
    shown.wait();
    assert!(!shown.is_open());
    let saved = shown.saved();
    let [lost, save] = &saved[..] else {
        panic!("{saved:?}")
    };
    // The one whose answer got lost is not made twice.
    assert_eq!(lost, save);
    assert_eq!((&*save.workflow, save.version), ("custom/release-notes", 3));
    assert_eq!(save.configuration_version, None);
    assert!(save.enabled);
    assert_eq!(save.input["brief"], "What changed today");
    assert_eq!(save.input["project"], "app");
    // It opens beside the others.
    assert!(shown.shows("workflow-schedules") && shown.shows("workflow-schedule-switch"));
    assert_eq!(shown.kept().len(), 5);
}

#[gpui_kit::test]
fn an_edit_keeps_what_was_saved_and_takes_the_version_of_now(cx: &mut TestAppContext) {
    let mut shown = Shown::schedules(1100., cx);
    shown.click(NOTES);
    shown.click("workflow-schedule-edit");
    shown.click("launcher-send");
    shown.wait();
    let saved = shown.saved();
    let [save] = &saved[..] else {
        panic!("{saved:?}")
    };
    assert_eq!(save.trigger_id.as_str(), "notes");
    assert_eq!((save.version, save.configuration_version), (3, Some(3)));
    assert_eq!(save.title.as_deref(), Some("Release notes"));
    assert_eq!(save.input["brief"], "Look at what failed last night.");
    let every_ms = 6 * 3_600_000;
    assert_eq!(save.schedule, Schedule::Interval { every_ms });
    // It stays off.
    assert!(!save.enabled);
}

#[gpui_kit::test]
fn a_schedule_waits_for_the_server_its_form_was_opened_on(cx: &mut TestAppContext) {
    let mut shown = Shown::schedules(1100., cx);
    let forms: [fn(&mut Shown); 2] = [
        |shown| {
            shown.click(NOTES);
            shown.click("workflow-schedule-edit");
        },
        |shown| {
            shown.click("workflow-section-library");
            shown.click("workflow-entry-custom/release-notes");
            shown.click("workflow-schedule");
        },
    ];
    for (saved, open) in forms.into_iter().enumerate() {
        open(&mut shown);
        shown.write("Typed here.");
        shown.switch_server();
        shown.click("launcher-send");
        shown.wait();
        assert_eq!(shown.saved().len(), saved);
        assert!(shown.is_open());

        shown.switch_server();
        shown.click("launcher-send");
        shown.wait();
        assert!(!shown.is_open());
        let sent = shown.saved();
        assert_eq!(sent.len(), saved + 1);
        let brief = sent[saved].input["brief"].as_str().unwrap();
        assert!(brief.contains("Typed here."), "{brief}");
    }
}

#[gpui_kit::test]
fn the_switch_and_the_delete_button_change_the_open_schedule(cx: &mut TestAppContext) {
    let mut shown = Shown::schedules(1100., cx);
    shown.click(NIGHTLY);
    shown.click("workflow-schedule-switch");
    // Nothing else is asked of it until the server answered.
    shown.click("workflow-schedule-switch");
    shown.click("workflow-schedule-edit");
    assert!(!shown.is_open());
    assert_eq!(shown.sent().len(), 1);
    shown.takes_schedule();
    assert_eq!(shown.kept()[0], ("Nightly check".into(), false));

    shown.click("workflow-schedule-delete");
    assert!(shown.is_open());
    shown.press("escape");
    assert_eq!(shown.sent().len(), 1);
    shown.click("workflow-schedule-delete");
    shown.press("enter");
    assert!(matches!(shown.sent()[1], Command::DeleteTrigger(_)));
    shown.answered(Err(Failure::Refused(WorkflowRequestError {
        reason: WorkflowErrorReason::Failed,
        message: "The disk is full.".into(),
        decision: None,
    })));
    assert!(shown.shows("workflow-schedule-switch"));
    shown.click("workflow-schedule-delete");
    shown.press("enter");
    shown.takes_schedule();
    assert_eq!(shown.kept().len(), 3);
    assert!(!shown.shows("workflow-schedule-switch"));
}

#[gpui_kit::test]
fn a_schedule_leads_to_its_runs_and_its_workflow(cx: &mut TestAppContext) {
    let mut shown = Shown::schedules(1100., cx);
    shown.click(ANSWERS);
    assert!(shown.shows("workflow-skipped"));
    shown.click("workflow-skipped-run-0");
    assert_eq!(shown.open_run().as_deref(), Some("run-1"));
    assert!(!shown.shows("workflow-schedules"));
    // The page kept its place.
    shown.click("workflow-section-schedules");
    shown.click("workflow-schedule-workflow");
    assert!(shown.shows("workflow-library") && shown.shows("workflow-start"));
    // One whose workflow is gone leads nowhere.
    shown.click("workflow-section-schedules");
    shown.click(REPORT);
    assert!(!shown.shows("workflow-schedule-workflow"));
}

#[gpui_kit::test]
fn a_narrow_page_shows_the_list_or_the_schedule(cx: &mut TestAppContext) {
    let mut shown = Shown::schedules(600., cx);
    shown.press("down enter");
    assert!(!shown.shows("workflow-schedules") && shown.shows("workflow-schedule-switch"));
    shown.press("escape");
    assert!(shown.shows("workflow-schedules"));
    shown.click(NOTES);
    shown.click("workflow-schedules-back");
    assert!(shown.shows("workflow-schedules"));
    shown.press("escape");
    assert_eq!(shown.asked(), ["close"]);
}

#[gpui_kit::test]
fn schedules_that_did_not_come_are_asked_for_again(cx: &mut TestAppContext) {
    let mut shown = Shown::schedules(1100., cx);
    let refusal = serde_json::json!({"message": "The disk is full.", "reason": "failed"});
    shown.change(|workflows| {
        let failed = WorkflowEvent::TriggersFailed(tern_core::RpcError::Failed(refusal));
        workflows.receive(failed)
    });
    // What came before stays, and can be read but not changed.
    shown.click(NIGHTLY);
    shown.click("workflow-schedule-switch");
    assert!(shown.sent().is_empty());
    shown.click("workflow-schedules-reload");
    assert_eq!(shown.asked(), ["schedules"]);
}
