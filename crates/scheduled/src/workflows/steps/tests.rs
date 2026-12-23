use jiff::Timestamp;
use tern_backend::{ConnectionStatus, WorkflowEvent};

use super::*;
use crate::testing::{
    branching_run, joined_run, sequential_run, workflow_run, workflow_run_detail, workflow_runs,
};
use crate::workflows::state::Workflows;

fn detail() -> WorkflowRunDetail {
    workflow_run(Timestamp::UNIX_EPOCH)
}

fn states(detail: &WorkflowRunDetail) -> Vec<(&str, StepState)> {
    let steps = steps(detail);
    steps.iter().map(|step| (step.name, step.state)).collect()
}

fn state_of(detail: &WorkflowRunDetail, name: &str) -> StepState {
    let steps = steps(detail);
    steps.iter().find(|step| step.name == name).unwrap().state
}

/// Every fake run.
fn runs() -> Vec<WorkflowRunDetail> {
    let now = Timestamp::UNIX_EPOCH;
    let listed = workflow_runs(now).runs.into_iter();
    listed
        .filter_map(|run| workflow_run_detail(&run.run_id, now))
        .chain([sequential_run(now), branching_run(now), joined_run(now)])
        .collect()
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

#[test]
fn a_step_the_run_went_past_never_ran() {
    // The review went on to the approval.
    let mut detail = branching_run(Timestamp::UNIX_EPOCH);
    assert_eq!(
        states(&detail),
        [
            ("implementation", StepState::Completed),
            ("review", StepState::Completed),
            ("fixes", StepState::NeverRan),
            ("approval", StepState::NeedsYou),
            ("merge", StepState::Pending),
        ]
    );

    // Until a step after the review is there, both ways are open.
    detail.steps.pop();
    assert_eq!(state_of(&detail, "fixes"), StepState::Pending);
    assert_eq!(state_of(&detail, "approval"), StepState::Pending);
}

#[test]
fn a_branch_the_snapshot_misses_is_still_to_come() {
    let mut detail = joined_run(Timestamp::UNIX_EPOCH);
    // The second branch started with the first, and has no step here yet.
    detail.steps.retain(|step| step.name.starts_with("first-"));
    for step in [
        "second-setup",
        "second-implementation",
        "second-checks",
        "comparison",
    ] {
        assert_eq!(state_of(&detail, step), StepState::Pending, "{step}");
    }
}

#[test]
fn another_attempt_counts_in_place_of_the_one_that_failed() {
    let mut detail = joined_run(Timestamp::UNIX_EPOCH);
    assert_eq!(
        state_of(&detail, "second-implementation"),
        StepState::Working
    );
    detail.steps[4].status = WorkflowStepStatus::Failed;
    assert_eq!(
        state_of(&detail, "second-implementation"),
        StepState::Failed
    );
}

#[test]
fn only_a_step_the_server_completed_is_complete() {
    for mut detail in runs() {
        let taken = std::mem::take(&mut detail.steps);
        for status in [
            WorkflowRunStatus::Running,
            WorkflowRunStatus::Paused,
            WorkflowRunStatus::Completed,
            WorkflowRunStatus::Stopped,
            WorkflowRunStatus::Cancelled,
            WorkflowRunStatus::Unknown,
        ] {
            detail.run.status = status;
            // Any part of what the server recorded.
            for part in 0..1_usize << taken.len() {
                let kept = taken.iter().enumerate();
                let kept = kept.filter(|(at, _)| part & (1 << at) != 0);
                detail.steps = kept.map(|(_, step)| step.clone()).collect();
                for step in steps(&detail) {
                    let completed = step
                        .taken
                        .is_some_and(|taken| taken.status == WorkflowStepStatus::Completed);
                    assert_eq!(
                        step.state == StepState::Completed,
                        completed,
                        "{}",
                        step.name
                    );
                }
            }
        }
    }
}

#[test]
fn a_lost_connection_completes_nothing() {
    for detail in runs() {
        let mut workflows = Workflows::default();
        workflows.status(&ConnectionStatus::Connected);
        workflows.open(Some(detail.run.run_id.clone()));
        workflows.receive(WorkflowEvent::Run(Box::new(detail.clone())));
        workflows.status(&ConnectionStatus::Disconnected("the network went".into()));

        // Its steps stay as they were last read, and it says that they may
        // have gone on.
        let open = workflows.open_run().unwrap();
        assert!(open.is_stale());
        assert_eq!(states(open.detail().unwrap()), states(&detail));
    }
}
