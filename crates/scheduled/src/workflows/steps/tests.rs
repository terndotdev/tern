use jiff::Timestamp;

use super::*;
use crate::testing::workflow_run;

fn detail() -> WorkflowRunDetail {
    workflow_run(Timestamp::UNIX_EPOCH)
}

fn states(detail: &WorkflowRunDetail) -> Vec<(&str, StepState)> {
    let steps = steps(detail);
    steps.iter().map(|step| (step.name, step.state)).collect()
}

#[test]
fn steps_follow_the_plan_whatever_order_they_started_in() {
    let mut detail = detail();
    detail.steps.remove(2);
    detail.steps.reverse();
    assert_eq!(
        states(&detail),
        [
            ("first-answer", StepState::Completed),
            ("second-answer", StepState::Completed),
            ("comparison", StepState::Pending),
            ("decision", StepState::NeedsYou),
        ]
    );

    // Without the plan there is only what the run has come to.
    detail.plan = None;
    assert_eq!(
        states(&detail),
        [
            ("decision", StepState::NeedsYou),
            ("second-answer", StepState::Completed),
            ("first-answer", StepState::Completed),
        ]
    );
}

#[test]
fn an_ended_run_has_no_step_left_to_wait_for() {
    let mut detail = detail();
    detail.run.status = WorkflowRunStatus::Cancelled;
    detail.steps.remove(2);
    detail.steps[1].status = WorkflowStepStatus::Failed;
    detail.steps[1].detail = Some("The provider is not signed in.".into());
    // The server ends what is under way in the run's own word.
    detail.steps[2].status = WorkflowStepStatus::Failed;
    detail.steps[2].detail = Some("cancelled".into());
    assert_eq!(
        states(&detail),
        [
            ("first-answer", StepState::Completed),
            ("second-answer", StepState::Failed),
            ("comparison", StepState::NeverRan),
            ("decision", StepState::Ended),
        ]
    );
}
