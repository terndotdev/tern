//! Another agent for a step, under the pointer and the keyboard.

use gpui_kit::{TestAppContext, px, size};
use serde_json::json;
use tern_backend::ConnectionStatus;
use tern_protocol::shell::ModelSelection;
use tern_protocol::workflow::{
    WorkflowErrorReason, WorkflowRequestError, WorkflowRunStatus, WorkflowStepStatus,
};
use tern_scheduled::testing;
use tern_scheduled::workflows::state::agents::{AgentEditing, Pick};
use tern_scheduled::workflows::{Command, Done, Failure};

use super::Shown;

/// The app's model picker.
const PICKER: &str = "agent-picker";
const APPLY: &str = "workflow-agent-apply";
const ROLE: &str = "workflow-agent-role";
const MISSED: &str = "workflow-agent-missed";

fn opus() -> ModelSelection {
    ModelSelection(json!({"instanceId": "claudeAgent", "model": "opus"}))
}

/// The page over `run`, large enough for all of it.
fn on<'a>(run: &str, cx: &'a mut TestAppContext) -> Shown<'a> {
    let mut shown = Shown::at(1000., run, cx);
    shown.cx.simulate_resize(size(px(2200.), px(1400.)));
    shown.draw();
    shown
}

impl Shown<'_> {
    /// Picks an agent in the app's picker.
    pub(super) fn pick_agent(&mut self) {
        self.click(PICKER);
        self.change(|workflows| {
            workflows.edit_agent(AgentEditing::Pick(Pick::Agent(opus())));
        });
    }

    pub(super) fn picker_is_open(&mut self) -> bool {
        self.fake.read_with(self.cx, |fake, _| fake.picker_open)
    }

    /// Has `step`, which the run came to, stand at `status`.
    fn set_step(&mut self, step: &str, status: WorkflowStepStatus) {
        self.change(|workflows| {
            testing::change_workflow_run(workflows, |detail| {
                let mut taken = detail.steps.last().unwrap().clone();
                taken.name = step.to_owned();
                taken.status = status;
                detail.steps.retain(|taken| taken.name != step);
                detail.steps.push(taken);
                if status == WorkflowStepStatus::Failed {
                    detail.run.status = WorkflowRunStatus::Paused;
                }
            });
        });
    }

    /// The steps that the last command gives another agent.
    pub(super) fn changed(&mut self) -> Vec<String> {
        let sent = self.sent();
        let input = sent.last().and_then(Command::agents);
        let changes = input.into_iter().flat_map(|input| &input.changes);
        changes.map(|change| change.step.clone()).collect()
    }
}

fn refused(reason: WorkflowErrorReason) -> Failure {
    Failure::Refused(WorkflowRequestError {
        reason,
        message: "The server says why.".into(),
        decision: None,
    })
}

#[gpui_kit::test]
fn a_step_that_has_not_started_is_given_another_agent(cx: &mut TestAppContext) {
    let mut shown = on("run-11", cx);
    // One at work has none to pick.
    shown.click("workflow-step-review");
    assert!(shown.shows("workflow-agent") && !shown.shows(PICKER));

    shown.click("workflow-step-fix-2");
    assert!(shown.shows(PICKER) && !shown.shows(APPLY));
    shown.pick_agent();
    assert!(shown.sent().is_empty(), "nothing goes before it is applied");
    shown.click(APPLY);
    shown.click(APPLY);
    assert_eq!(shown.sent().len(), 1);
    assert_eq!(shown.changed(), ["fix-2"]);
    shown.answered(Ok(Done::AgentsChanged));
    assert!(shown.shows(PICKER) && !shown.shows(APPLY));

    // It can go back to the plan's, and the pick can be put away.
    shown.click("workflow-agent-planned");
    assert!(shown.shows(APPLY));
    shown.click("workflow-agent-cancel");
    assert!(!shown.shows(APPLY));
}

#[gpui_kit::test]
fn the_keyboard_gives_all_steps_of_a_role_another_agent(cx: &mut TestAppContext) {
    let mut shown = on("run-11", cx);
    shown.click("workflow-step-review-2");
    shown.pick_agent();
    // Past the picker, the way back to the plan's agent and this step only.
    shown.press("tab tab tab tab enter");
    // The arrows stay off the steps while the keys are here.
    shown.press("down");
    assert_eq!(shown.picked().as_deref(), Some("review-2"));
    shown.press("tab enter");
    assert_eq!(shown.changed(), ["review-2", "review-3"]);

    // The only step of its role has no others to go along.
    let mut shown = on("run-10", cx);
    shown.click("workflow-step-comparison");
    shown.pick_agent();
    assert!(shown.shows(APPLY) && !shown.shows(ROLE));
}

#[gpui_kit::test]
fn a_step_that_starts_closes_the_picker_and_says_so(cx: &mut TestAppContext) {
    let mut shown = on("run-11", cx);
    shown.click("workflow-step-fix-2");
    shown.click(PICKER);
    assert!(shown.picker_is_open());
    shown.set_step("fix-2", WorkflowStepStatus::Running);
    assert!(!shown.picker_is_open() && !shown.shows(PICKER));
    assert!(shown.shows(MISSED));
    shown.click("workflow-agent-missed-dismiss");
    assert!(!shown.shows(MISSED));

    // The server can know first.
    shown.click("workflow-step-fix-3");
    shown.pick_agent();
    shown.click(APPLY);
    shown.answered(Err(refused(WorkflowErrorReason::Started)));
    assert!(!shown.picker_is_open() && !shown.shows(APPLY));
    assert!(shown.shows(MISSED));
}

#[gpui_kit::test]
fn the_picker_closes_when_another_step_is_picked(cx: &mut TestAppContext) {
    let mut shown = on("run-11", cx);
    shown.click("workflow-step-fix-2");
    shown.click(PICKER);
    shown.click("workflow-step-fix-3");
    assert!(!shown.picker_is_open() && shown.shows(PICKER));

    // Neither is there one to pick from without a connection.
    shown.pick_agent();
    assert!(shown.picker_is_open());
    shown.change(|workflows| {
        workflows.status(&ConnectionStatus::Disconnected("The network went.".into()));
    });
    assert!(!shown.picker_is_open());
    shown.click(APPLY);
    assert!(shown.sent().is_empty());
}

#[gpui_kit::test]
fn a_failed_step_is_tried_again_by_another_agent(cx: &mut TestAppContext) {
    let mut shown = on("run-8", cx);
    shown.set_step("implementation", WorkflowStepStatus::Failed);
    assert!(!shown.shows("workflow-pause"));
    // The card that says why the run paused leads to the step, also where that
    // is out of sight.
    shown.cx.simulate_resize(size(px(1000.), px(420.)));
    shown.draw();
    shown.click("workflow-retry");
    let view = shown.page.read_with(shown.cx, |page, _| page.view);
    let apply = shown.cx.debug_bounds(APPLY).unwrap();
    assert_eq!(apply.intersect(&view), apply);
    shown.cx.simulate_resize(size(px(1000.), px(1400.)));
    shown.draw();
    assert_eq!(shown.picked().as_deref(), Some("implementation"));
    assert!(shown.picker_is_open());
    assert!(!shown.shows("workflow-retry"));
    shown.click(APPLY);
    assert!(shown.sent().is_empty(), "no agent was picked");
    // Esc puts it away before it leaves the page.
    shown.press("escape");
    assert!(!shown.shows(APPLY) && shown.asked().is_empty());

    // So does the step itself.
    shown.click("workflow-agent-retry");
    shown.pick_agent();
    shown.click(APPLY);
    assert!(matches!(shown.sent()[..], [Command::RetryWithAgents(_)]));
    assert_eq!(shown.changed(), ["implementation"]);
}

#[gpui_kit::test]
fn a_run_is_paused_and_an_older_server_offers_neither(cx: &mut TestAppContext) {
    let mut shown = on("run-11", cx);
    shown.click("workflow-pause");
    assert!(matches!(shown.sent()[..], [Command::Pause(_)]));

    let mut shown = on("run-11", cx);
    shown.click("workflow-step-fix-2");
    shown.change(testing::receive_older_workflow_run);
    assert!(!shown.shows("workflow-pause"));
    assert!(!shown.shows("workflow-agent") && !shown.shows(PICKER));
    assert!(shown.shows("workflow-cancel") && shown.shows("workflow-picked-step"));
}
