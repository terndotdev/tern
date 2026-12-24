//! Fake runs of each shape a workflow takes, with their plans and steps, apart
//! from those a server lists.

use jiff::{Timestamp, ToSpan as _};
use serde_json::json;
use tern_protocol::shell::ModelSelection;
use tern_protocol::workflow::{
    WorkflowChoice, WorkflowFanOut, WorkflowPath, WorkflowPlan, WorkflowPlanQuestion,
    WorkflowPlanStep, WorkflowRun, WorkflowRunDetail, WorkflowRunStatus, WorkflowStep,
    WorkflowStepKind, WorkflowStepStatus, WorkflowWait,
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

/// The step of [`splitting_run`] that works through the list of parts.
pub const WORKER: &str = "worker";

/// A run of a workflow that somebody wrote: an agent splits the work into at
/// most six parts, one more works on each, two at once, and another merges what
/// they made. It is still splitting, so one step stands for all the workers.
pub fn splitting_run(now: Timestamp) -> WorkflowRunDetail {
    let iso = |minutes: i64| (now + minutes.minutes()).to_string();
    let unclear = WorkflowPath {
        when: Some("unclear".into()),
        ..end(WorkflowRunStatus::Stopped)
    };
    detail(
        WorkflowRun {
            workflow: "custom/split".into(),
            status: WorkflowRunStatus::Waiting,
            waits_on: Some(WorkflowWait::Agent),
            current_steps: vec!["split".into()],
            ..run("run-12", "Search all threads", iso(-5), iso(-3))
        },
        WorkflowPlan {
            start: vec!["split".into()],
            steps: vec![
                planned_agent("split", "gpt-5", vec![unclear, to(&[WORKER])]),
                WorkflowPlanStep {
                    fan_out: Some(WorkflowFanOut {
                        step: WORKER.into(),
                        worker: None,
                        most: 6,
                        at_once: Some(2),
                    }),
                    ..planned_agent(WORKER, "gpt-5-mini", vec![to(&["changes"])])
                },
                planned("changes", vec![to(&["merge"])]),
                planned_agent("merge", "gpt-5", vec![end(WorkflowRunStatus::Completed)]),
            ],
        },
        vec![WorkflowStep {
            thread: Some(thread("split")),
            ..step("split", WorkflowStepKind::Agent, iso(-5))
        }],
    )
}

/// The run of [`splitting_run`] once the work is split into five parts: the
/// first is made, two agents work on the next ones, and the rest wait for them.
pub fn split_run(now: Timestamp) -> WorkflowRunDetail {
    let iso = |minutes: i64| (now + minutes.minutes()).to_string();
    let mut detail = splitting_run(now);
    split(&mut detail, 5);
    detail.run = WorkflowRun {
        workflow: detail.run.workflow,
        status: detail.run.status,
        waits_on: detail.run.waits_on,
        current_steps: vec!["worker-2".into(), "worker-3".into()],
        ..run("run-13", "Export a thread", iso(-24), iso(-6))
    };
    let working = |name: &str, since: i64| WorkflowStep {
        thread: Some(thread(name)),
        ..step(name, WorkflowStepKind::Agent, iso(since))
    };
    detail.steps = vec![
        answered("split", "Five parts.", iso(-24), iso(-20)),
        answered("worker-1", "The menu is made.", iso(-20), iso(-6)),
        working("worker-2", -20),
        working("worker-3", -6),
    ];
    detail
}

/// Has the agent of [`splitting_run`] return `count` parts: a worker for each
/// takes the place of the step that stood for them, as in the server's plan.
pub fn split(detail: &mut WorkflowRunDetail, count: u32) {
    let workers: Vec<String> = (1..=count).map(|nth| format!("{WORKER}-{nth}")).collect();
    let Some(plan) = &mut detail.plan else { return };
    let Some(at) = plan.steps.iter().position(|step| step.name == WORKER) else {
        return;
    };
    let stood = plan.steps.remove(at);
    let steps = (1..).zip(&workers).map(|(number, name)| WorkflowPlanStep {
        name: name.clone(),
        fan_out: stood.fan_out.clone().map(|list| WorkflowFanOut {
            worker: Some(number),
            ..list
        }),
        ..stood.clone()
    });
    plan.steps.splice(at..at, steps);
    for path in plan.steps.iter_mut().flat_map(|step| &mut step.next) {
        if path.steps == [WORKER] {
            path.steps.clone_from(&workers);
        }
    }
    for step in detail.steps.iter_mut().filter(|step| step.name == "split") {
        step.status = WorkflowStepStatus::Completed;
        step.ended_at = Some(detail.run.updated_at.clone());
    }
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
