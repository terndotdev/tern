//! Fake runs of each shape a workflow takes, with their plans and steps, apart
//! from those a server lists.

use jiff::{Timestamp, ToSpan as _};
use serde_json::json;
use tern_protocol::shell::ModelSelection;
use tern_protocol::workflow::{
    WorkflowChoice, WorkflowPath, WorkflowPlan, WorkflowPlanQuestion, WorkflowPlanStep,
    WorkflowRun, WorkflowRunDetail, WorkflowRunStatus, WorkflowStep, WorkflowStepKind,
    WorkflowStepStatus, WorkflowWait,
};

use super::{run, step, thread};

/// A run of one step after another: the setup is done, an agent works on the
/// implementation, and the checks come next.
pub fn sequential_run(now: Timestamp) -> WorkflowRunDetail {
    let iso = |minutes: i64| (now + minutes.minutes()).to_string();
    detail(
        WorkflowRun {
            workflow: "implement".into(),
            status: WorkflowRunStatus::Waiting,
            waits_on: Some(WorkflowWait::Agent),
            current_steps: vec!["implementation".into()],
            ..run("run-8", "Remember the window size", iso(-12), iso(-11))
        },
        WorkflowPlan {
            start: vec!["setup".into()],
            steps: vec![
                planned("setup", vec![to(&["implementation"])]),
                planned_agent("implementation", "gpt-5", vec![to(&["checks"])]),
                planned("checks", vec![end(WorkflowRunStatus::Completed)]),
            ],
        },
        vec![
            completed("setup", WorkflowStepKind::Step, iso(-12), iso(-11)),
            WorkflowStep {
                thread: Some(thread("implementation")),
                ..step("implementation", WorkflowStepKind::Agent, iso(-11))
            },
        ],
    )
}

/// A run that branches: the review asked for no changes, so it passed over
/// `fixes` and waits for a person to approve it. Approved it goes on to
/// `merge`, and otherwise it stops.
pub fn branching_run(now: Timestamp) -> WorkflowRunDetail {
    let iso = |minutes: i64| (now + minutes.minutes()).to_string();
    let choice = |value: &str, description: &str| WorkflowChoice {
        value: value.into(),
        description: Some(description.into()),
        require_reason: false,
    };
    let when = |outcome: &str, path: WorkflowPath| WorkflowPath {
        when: Some(outcome.into()),
        ..path
    };
    detail(
        WorkflowRun {
            workflow: "implement-and-review".into(),
            status: WorkflowRunStatus::Waiting,
            waits_on: Some(WorkflowWait::Question),
            current_steps: vec!["approval".into()],
            ..run("run-9", "Sort the list by date", iso(-70), iso(-15))
        },
        WorkflowPlan {
            start: vec!["implementation".into()],
            steps: vec![
                planned_agent("implementation", "gpt-5", vec![to(&["review"])]),
                planned_agent(
                    "review",
                    "gpt-5-mini",
                    vec![when("changes", to(&["fixes"])), to(&["approval"])],
                ),
                planned_agent("fixes", "gpt-5", vec![to(&["approval"])]),
                WorkflowPlanStep {
                    kind: WorkflowStepKind::Ask,
                    question: Some(WorkflowPlanQuestion {
                        title: Some("Merge it?".into()),
                        choices: vec![
                            choice("merge", "Merge the branch."),
                            WorkflowChoice {
                                require_reason: true,
                                ..choice("stop", "Keep the branch, and say why.")
                            },
                        ],
                    }),
                    ..planned(
                        "approval",
                        vec![
                            when("merge", to(&["merge"])),
                            when("stop", end(WorkflowRunStatus::Stopped)),
                            end(WorkflowRunStatus::Skipped),
                        ],
                    )
                },
                planned("merge", vec![end(WorkflowRunStatus::Completed)]),
            ],
        },
        vec![
            answered(
                "implementation",
                "The list sorts by date.",
                iso(-70),
                iso(-30),
            ),
            answered("review", "Nothing to change.", iso(-30), iso(-15)),
            step("approval", WorkflowStepKind::Ask, iso(-15)),
        ],
    )
}

/// A run of two branches of several steps, which a comparison joins: the first
/// waits in line for its checks behind another step, and the second is at its
/// second attempt to implement, after the first one paused the run.
pub fn joined_run(now: Timestamp) -> WorkflowRunDetail {
    let iso = |minutes: i64| (now + minutes.minutes()).to_string();
    detail(
        WorkflowRun {
            workflow: "compare-implementations".into(),
            status: WorkflowRunStatus::Waiting,
            waits_on: Some(WorkflowWait::Agent),
            current_steps: vec!["first-checks".into(), "second-implementation".into()],
            pauses: 1,
            ..run("run-10", "Two ways to page the history", iso(-40), iso(-5))
        },
        WorkflowPlan {
            start: vec!["first-setup".into(), "second-setup".into()],
            steps: vec![
                planned("first-setup", vec![to(&["first-implementation"])]),
                planned("second-setup", vec![to(&["second-implementation"])]),
                planned_agent("first-implementation", "gpt-5", vec![to(&["first-checks"])]),
                planned_agent(
                    "second-implementation",
                    "gpt-5-mini",
                    vec![to(&["second-checks"])],
                ),
                planned("first-checks", vec![to(&["comparison"])]),
                planned("second-checks", vec![to(&["comparison"])]),
                planned_agent(
                    "comparison",
                    "gpt-5",
                    vec![end(WorkflowRunStatus::Completed)],
                ),
            ],
        },
        vec![
            completed("first-setup", WorkflowStepKind::Step, iso(-40), iso(-39)),
            completed("second-setup", WorkflowStepKind::Step, iso(-40), iso(-39)),
            answered(
                "first-implementation",
                "The history pages by cursor.",
                iso(-39),
                iso(-10),
            ),
            WorkflowStep {
                status: WorkflowStepStatus::Queued,
                attempts: 0,
                ahead: Some(1),
                ..step("first-checks", WorkflowStepKind::Step, iso(-10))
            },
            WorkflowStep {
                attempts: 2,
                thread: Some(thread("second-implementation")),
                ..step("second-implementation", WorkflowStepKind::Agent, iso(-5))
            },
        ],
    )
}

/// A run whose steps come again in every round: an agent reviews what another
/// implemented, and two rounds of fixes, each with a review, can still follow
/// until a person decides.
pub fn rounds_run(now: Timestamp) -> WorkflowRunDetail {
    let iso = |minutes: i64| (now + minutes.minutes()).to_string();
    detail(
        WorkflowRun {
            workflow: "implement-review".into(),
            status: WorkflowRunStatus::Waiting,
            waits_on: Some(WorkflowWait::Agent),
            current_steps: vec!["review".into()],
            ..run("run-11", "Keep the scroll position", iso(-30), iso(-4))
        },
        WorkflowPlan {
            start: vec!["implement".into()],
            steps: vec![
                planned_agent("implement", "gpt-5", vec![to(&["review"])]),
                planned_agent("review", "gpt-5-mini", vec![to(&["fix-2"])]),
                planned_agent("fix-2", "gpt-5", vec![to(&["review-2"])]),
                planned_agent("review-2", "gpt-5-mini", vec![to(&["fix-3"])]),
                planned_agent("fix-3", "gpt-5", vec![to(&["review-3"])]),
                planned_agent("review-3", "gpt-5-mini", vec![to(&["decide"])]),
                WorkflowPlanStep {
                    kind: WorkflowStepKind::Ask,
                    ..planned("decide", vec![end(WorkflowRunStatus::Completed)])
                },
            ],
        },
        vec![
            answered("implement", "The list keeps its place.", iso(-30), iso(-4)),
            WorkflowStep {
                thread: Some(thread("review")),
                ..step("review", WorkflowStepKind::Agent, iso(-4))
            },
        ],
    )
}

/// A step of a plan that the server does itself, with the ways on from it.
fn planned(name: &str, next: Vec<WorkflowPath>) -> WorkflowPlanStep {
    WorkflowPlanStep {
        name: name.into(),
        kind: WorkflowStepKind::Step,
        model_selection: None,
        access: None,
        agent_editable: false,
        agent_lock: None,
        fan_out: None,
        question: None,
        next,
    }
}

fn planned_agent(name: &str, model: &str, next: Vec<WorkflowPath>) -> WorkflowPlanStep {
    WorkflowPlanStep {
        kind: WorkflowStepKind::Agent,
        model_selection: Some(ModelSelection(
            json!({"instanceId": "codex", "model": model}),
        )),
        ..planned(name, next)
    }
}

fn to(steps: &[&str]) -> WorkflowPath {
    WorkflowPath {
        when: None,
        steps: steps.iter().map(|&step| step.into()).collect(),
        ends: None,
    }
}

fn end(status: WorkflowRunStatus) -> WorkflowPath {
    WorkflowPath {
        when: None,
        steps: Vec::new(),
        ends: Some(status),
    }
}

/// `run` with its plan and steps, at the revision of
/// [`workflow_runs`](super::workflow_runs).
fn detail(run: WorkflowRun, plan: WorkflowPlan, steps: Vec<WorkflowStep>) -> WorkflowRunDetail {
    WorkflowRunDetail {
        revision: 10,
        run,
        plan: Some(plan),
        steps,
        worktrees: Vec::new(),
        result: None,
    }
}

/// A step an agent completed in its thread with `answer`.
fn answered(name: &str, answer: &str, started_at: String, ended_at: String) -> WorkflowStep {
    WorkflowStep {
        thread: Some(thread(name)),
        result: Some(json!(answer)),
        ..completed(name, WorkflowStepKind::Agent, started_at, ended_at)
    }
}

fn completed(
    name: &str,
    kind: WorkflowStepKind,
    started_at: String,
    ended_at: String,
) -> WorkflowStep {
    WorkflowStep {
        status: WorkflowStepStatus::Completed,
        ended_at: Some(ended_at),
        ..step(name, kind, started_at)
    }
}
