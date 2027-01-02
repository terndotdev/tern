use jiff::Timestamp;
use serde_json::json;
use tern_core::server_events::{ConnectionStatus, WorkflowEvent};
use tern_protocol::ids::WorkflowRunId;

use super::*;
use crate::testing::{
    WORKER, branching_run, joined_run, rounds_run, sequential_run, split, split_run, splitting_run,
    workflow_run, workflow_run_detail, workflow_runs,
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
        .chain([sequential_run, branching_run, joined_run, rounds_run].map(|shape| shape(now)))
        .chain([splitting_run, split_run].map(|shape| shape(now)))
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
            ("compare", StepState::Pending),
            ("decide", StepState::NeedsYou),
        ]
    );

    // Without the plan there is only what the run has come to.
    detail.plan = None;
    assert_eq!(
        states(&detail),
        [
            ("decide", StepState::NeedsYou),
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
            ("compare", StepState::NeverRan),
            ("decide", StepState::Ended),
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
fn a_step_that_no_one_works_on_says_what_holds_it() {
    let mut detail = joined_run(Timestamp::UNIX_EPOCH);
    assert_eq!(state_of(&detail, "first-checks"), StepState::Queued);
    // A paused run gives no step a place.
    detail.run.status = WorkflowRunStatus::Paused;
    assert_eq!(state_of(&detail, "first-checks"), StepState::Paused);
    assert_eq!(
        state_of(&detail, "second-implementation"),
        StepState::Working
    );
    for kind in [
        WorkflowStepKind::Wait,
        WorkflowStepKind::Sleep,
        WorkflowStepKind::Queue,
    ] {
        detail.steps[4].kind = kind;
        assert_eq!(
            state_of(&detail, "second-implementation"),
            StepState::Waiting
        );
    }
}

#[test]
fn a_step_takes_time_until_it_ends_or_its_run_does() {
    let now: Timestamp = "2026-12-23T09:00:00Z".parse().unwrap();
    let mut detail = joined_run(now);
    let minutes = |detail: &WorkflowRunDetail, name: &str| {
        let steps = steps(detail);
        let step = steps.iter().find(|step| step.name == name).unwrap();
        let (since, until) = step.span(&detail.run, now)?;
        Some(until.duration_since(since).as_mins())
    };
    assert_eq!(minutes(&detail, "first-implementation"), Some(29));
    assert_eq!(minutes(&detail, "second-implementation"), Some(5));
    assert_eq!(minutes(&detail, "comparison"), None);

    // The server lost sight of it, and does not know when it ended.
    detail.steps[4].status = WorkflowStepStatus::Interrupted;
    assert_eq!(minutes(&detail, "second-implementation"), None);

    detail.steps[4].status = WorkflowStepStatus::Running;
    detail.run.ended_at = Some((now - jiff::SignedDuration::from_mins(2)).to_string());
    assert_eq!(minutes(&detail, "second-implementation"), Some(3));
}

#[test]
fn a_result_is_words_or_data_and_a_question_has_its_decision() {
    let mut detail = detail();
    fn result(detail: &WorkflowRunDetail) -> Option<Produced<'_>> {
        steps(detail)[0].result()
    }
    let words = |words| Some(Produced::Words(words));
    let data = |lines: &str| Some(Produced::Data(lines.into()));
    assert_eq!(result(&detail), words("Add an index first."));
    detail.steps[0].result = Some(json!({"passed": true, "summary": "All good."}));
    assert_eq!(result(&detail), data("passed: true\nsummary: All good."));
    detail.steps[0].result = Some(json!(["a", 1]));
    assert_eq!(result(&detail), data(r#"["a",1]"#));
    // The server put what the others did into words.
    detail.steps[0].result = Some(json!({"result": "clean", "text": "Review: **clean**"}));
    assert_eq!(result(&detail), words("Review: **clean**"));
    // An agent's own words say more than its data.
    detail.steps[0].said = Some("Nothing to change.\n".into());
    assert_eq!(result(&detail), words("Nothing to change."));
    detail.steps[0].result = None;
    assert_eq!(result(&detail), words("Nothing to change."));
    detail.steps[0].said = None;
    for nothing in [None, Some(json!(null)), Some(json!(" ")), Some(json!({}))] {
        detail.steps[0].result = nothing;
        assert_eq!(result(&detail), None);
    }

    let decided =
        workflow_run_detail(&WorkflowRunId("run-4".into()), Timestamp::UNIX_EPOCH).unwrap();
    assert_eq!(steps(&decided)[3].result(), None);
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

#[test]
fn a_step_does_what_the_first_round_of_it_did() {
    let rounds = rounds_run(Timestamp::UNIX_EPOCH).plan.unwrap();
    let of = |step| role("implement-review", &rounds, step);
    for (step, role) in [
        ("implement", "implement"),
        ("fix-2", "implement"),
        ("review", "review"),
        ("review-3", "review"),
        ("decide", "decide"),
        ("a-step-the-plan-lacks-2", "a-step-the-plan-lacks-2"),
    ] {
        assert_eq!(of(step), role);
    }

    // `fix` is the implementation's in that workflow alone.
    assert_eq!(role("another", &rounds, "fix-2"), "fix-2");
    // Those side by side do each their own.
    let mut sides = joined_run(Timestamp::UNIX_EPOCH).plan.unwrap();
    for (index, step) in sides.steps.iter_mut().enumerate() {
        step.name = format!("answer-{}", index + 1);
    }
    assert_eq!(role("compare-answers", &sides, "answer-2"), "answer-2");
    // The workers of a list do the same as each other, whatever they are named.
    let split = split_run(Timestamp::UNIX_EPOCH).plan.unwrap();
    for worker in ["worker-1", "worker-5"] {
        assert_eq!(role("custom/split", &split, worker), WORKER);
    }
}

#[test]
fn a_step_that_works_through_a_list_says_how_many_do() {
    let workers = |detail: &WorkflowRunDetail, name: &str| {
        let steps = steps(detail);
        let step = steps.iter().find(|step| step.name == name).unwrap();
        step.workers(detail.plan.as_ref().unwrap())
    };
    let mut detail = splitting_run(Timestamp::UNIX_EPOCH);
    assert_eq!(workers(&detail, WORKER), Some((Workers::UpTo(6), Some(2))));
    assert_eq!(workers(&detail, "merge"), None);
    split(&mut detail, 3);
    assert_eq!(
        workers(&detail, "worker-3"),
        Some((Workers::InAll(3), Some(2)))
    );
    // None waits for another when all of them work at once.
    let mut detail = splitting_run(Timestamp::UNIX_EPOCH);
    split(&mut detail, 2);
    assert_eq!(
        workers(&detail, "worker-1"),
        Some((Workers::InAll(2), None))
    );
}

#[test]
fn the_workers_of_a_step_are_found_in_its_place() {
    let place = |detail: &WorkflowRunDetail| {
        let step = in_place_of(detail, WORKER);
        step.map(|step| step.name.to_owned())
    };
    let mut detail = splitting_run(Timestamp::UNIX_EPOCH);
    assert_eq!(place(&detail), None);
    split(&mut detail, 2);
    assert_eq!(place(&detail).as_deref(), Some("worker-1"));
    assert_eq!(in_place_of(&detail, "gone"), None);
    // Past those at work, and back at the first once there is none to come.
    let mut detail = split_run(Timestamp::UNIX_EPOCH);
    assert_eq!(place(&detail).as_deref(), Some("worker-4"));
    let ended = detail.steps[1].clone();
    detail
        .steps
        .extend(["worker-4", "worker-5"].map(|name| WorkflowStep {
            name: name.into(),
            ..ended.clone()
        }));
    assert_eq!(place(&detail).as_deref(), Some("worker-1"));
    let mut detail = splitting_run(Timestamp::UNIX_EPOCH);
    split(&mut detail, 0);
    assert_eq!(place(&detail), None);
}
