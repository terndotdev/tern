use jiff::Timestamp;
use tern_protocol::ids::WorkflowRunId;
use tern_protocol::workflow::{WorkflowRunStatus, WorkflowStepStatus};

use super::*;
use crate::testing::{joined_run, sequential_run, workflow_run_detail};

fn now() -> Timestamp {
    "2026-12-23T09:00:00Z".parse().unwrap()
}

fn listed(run: &str) -> WorkflowRunDetail {
    workflow_run_detail(&WorkflowRunId(run.into()), now()).unwrap()
}

/// What happened and to what, without when.
fn told(detail: &WorkflowRunDetail) -> Vec<(Option<&str>, What<'_>)> {
    let events = events(detail).into_iter();
    events.map(|event| (event.step, event.what)).collect()
}

#[test]
fn a_run_tells_the_latest_first_and_a_step_once() {
    let run = joined_run(now());
    assert_eq!(
        told(&run),
        [
            (Some("second-implementation"), What::Started { attempt: 2 }),
            (Some("first-checks"), What::Queued { ahead: 1 }),
            (Some("first-implementation"), What::Completed),
            (Some("second-setup"), What::Completed),
            (Some("first-setup"), What::Completed),
            (None, What::RunStarted),
        ]
    );
}

#[test]
fn a_failure_says_why_and_stays_beside_the_attempt_it_ended() {
    let mut run = listed("run-3");
    let failed = &events(&run)[0];
    assert_eq!(failed.step, Some("second-answer"));
    assert_eq!(failed.what, What::Failed);
    assert_eq!(failed.why, Some("The provider is not signed in."));

    run.steps[1].attempts = 3;
    assert_eq!(
        told(&run)[..2],
        [
            (Some("second-answer"), What::Failed),
            (Some("first-answer"), What::Completed),
        ]
    );
    assert!(told(&run).contains(&(Some("second-answer"), What::Started { attempt: 3 })));
}

#[test]
fn a_run_that_ended_ends_what_was_under_way_with_it() {
    let run = listed("run-4");
    let decision = run.steps[3].decision.as_ref().unwrap();
    assert_eq!(
        told(&run)[..2],
        [
            (None, What::RunEnded(State::Completed)),
            (Some("decision"), What::Decided(decision)),
        ]
    );
    assert_eq!(
        told(&listed("run-5")),
        [
            (None, What::RunEnded(State::Cancelled)),
            (Some("first-answer"), What::Completed),
            (None, What::RunStarted),
        ]
    );
}

#[test]
fn nothing_ends_before_the_server_says_so() {
    let mut run = sequential_run(now());
    run.steps[1].status = WorkflowStepStatus::Unknown;
    run.run.status = WorkflowRunStatus::Unknown;
    assert_eq!(
        told(&run),
        [
            (Some("implementation"), What::Started { attempt: 1 }),
            (Some("setup"), What::Completed),
            (None, What::RunStarted),
        ]
    );
}
