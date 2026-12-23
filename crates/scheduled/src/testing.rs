//! Fakes of a server's scheduled tasks and workflow runs, for tests and
//! examples that run without a server. Behind the `testing` feature.

use jiff::{Timestamp, ToSpan as _};
use serde_json::json;
use tern_protocol::ids::{ProjectId, ScheduledTaskId, ThreadId, WorkflowQuestionId, WorkflowRunId};
use tern_protocol::scheduled_task::{RunStatus, Schedule, ScheduledTask, ScheduledTaskList};
use tern_protocol::shell::ModelSelection;
use tern_protocol::workflow::{
    WorkflowChoice, WorkflowPath, WorkflowPlan, WorkflowPlanQuestion, WorkflowPlanStep,
    WorkflowQuestion, WorkflowReference, WorkflowRun, WorkflowRunDetail, WorkflowRunStatus,
    WorkflowRunSubject, WorkflowRunsSnapshot, WorkflowStep, WorkflowStepKind, WorkflowStepStatus,
    WorkflowTemplate, WorkflowThread, WorkflowWait,
};

/// The project the fake tasks and workflow runs are in.
pub const PROJECT: &str = "project-1";

/// A server's tasks around `now`, one of each schedule: a fixed time on
/// weekdays whose last run succeeded, an interval whose last run failed, a
/// paused one-time run, and a webhook that never ran. The server runs fixed
/// times in Seoul.
pub fn task_list(now: Timestamp) -> ScheduledTaskList {
    let iso = |hours: i64| (now + hours.hours()).to_string();
    ScheduledTaskList {
        tasks: vec![
            ScheduledTask {
                next_run_at: Some(iso(9)),
                last_run_at: Some(iso(-15)),
                last_run_status: RunStatus::Succeeded,
                run_count: 12,
                ..task(
                    "task-1",
                    "Nightly checks",
                    Schedule::FixedTime {
                        time_of_day: "2:00".into(),
                        weekdays: Some(vec![1, 2, 3, 4, 5]),
                    },
                )
            },
            ScheduledTask {
                next_run_at: Some(iso(4)),
                last_run_at: Some(iso(-2)),
                last_run_status: RunStatus::Failed,
                last_run_error: Some("The provider is not signed in.".into()),
                run_count: 3,
                ..task(
                    "task-2",
                    "Dependency updates",
                    Schedule::Interval {
                        every_ms: 21_600_000,
                    },
                )
            },
            ScheduledTask {
                enabled: false,
                ..task(
                    "task-3",
                    "Release notes",
                    Schedule::Once { run_at: iso(72) },
                )
            },
            task("task-4", "Deploy hook", Schedule::Webhook),
        ],
        time_zone: Some("Asia/Seoul".into()),
    }
}

fn task(id: &str, title: &str, schedule: Schedule) -> ScheduledTask {
    ScheduledTask {
        id: ScheduledTaskId(id.into()),
        title: title.into(),
        prompt: "Check the project and report.".into(),
        enabled: true,
        schedule,
        project_id: ProjectId(PROJECT.into()),
        thread_id: None,
        thread_mode: None,
        workspace_strategy: json!({"type": "root"}),
        model_selection: ModelSelection(json!({"instanceId": "codex", "model": "gpt-5"})),
        runtime_mode: "full-access".into(),
        interaction_mode: "default".into(),
        created_at: "2026-11-01T00:00:00.000Z".into(),
        updated_at: "2026-11-01T00:00:00.000Z".into(),
        next_run_at: None,
        last_run_at: None,
        last_run_status: RunStatus::Never,
        last_run_error: None,
        run_count: 0,
        blocked_by_policy: None,
    }
}

/// The fake workflow: two models answer the same question side by side, a
/// third compares them, and a person decides.
const WORKFLOW: &str = "second-opinion";

/// A server's workflow runs around `now`, at revision 10, one for each place
/// a list shows them in: `run-1` waits on `question-1`, `run-2` on its two
/// agents, `run-3` is paused by a step that failed, `run-4` completed and
/// `run-5` was cancelled.
pub fn workflow_runs(now: Timestamp) -> WorkflowRunsSnapshot {
    let iso = |minutes: i64| (now + minutes.minutes()).to_string();
    WorkflowRunsSnapshot {
        revision: 10,
        workflows: vec![WorkflowTemplate {
            name: WORKFLOW.into(),
            version: 1,
        }],
        runs: vec![
            WorkflowRun {
                status: WorkflowRunStatus::Waiting,
                waits_on: Some(WorkflowWait::Agent),
                current_steps: vec!["first-answer".into(), "second-answer".into()],
                ..run("run-2", "Is a queue worth it here?", iso(-6), iso(-1))
            },
            WorkflowRun {
                status: WorkflowRunStatus::Paused,
                detail: Some("The provider is not signed in.".into()),
                current_steps: vec!["second-answer".into()],
                pauses: 1,
                ..run("run-3", "Split the settings page?", iso(-50), iso(-45))
            },
            WorkflowRun {
                status: WorkflowRunStatus::Waiting,
                waits_on: Some(WorkflowWait::Question),
                current_steps: vec!["decision".into()],
                ..run("run-1", "Cache the list or index it?", iso(-90), iso(-20))
            },
            WorkflowRun {
                status: WorkflowRunStatus::Completed,
                ended_at: Some(iso(-300)),
                ..run("run-4", "Which date library?", iso(-360), iso(-300))
            },
            WorkflowRun {
                status: WorkflowRunStatus::Cancelled,
                ended_at: Some(iso(-1_440)),
                ..run("run-5", "Move to a monorepo?", iso(-1_500), iso(-1_440))
            },
        ],
        history: None,
        questions: vec![WorkflowQuestion {
            run_id: WorkflowRunId("run-1".into()),
            name: "decision".into(),
            question_id: WorkflowQuestionId("question-1".into()),
            title: "Which answer do you go with?".into(),
            text: Some("Both agree on an index. They differ on when to add the cache.".into()),
            choices: choices(),
            references: ["first-answer", "second-answer", "comparison"]
                .map(|step| WorkflowReference {
                    step: step.into(),
                    thread: Some(thread(step)),
                })
                .into(),
            asked_at: iso(-20),
            deadline: None,
        }],
    }
}

/// `run-1` of [`workflow_runs`] with its plan and steps, as its server sends
/// it while it is open: three agents are done and the decision waits.
pub fn workflow_run(now: Timestamp) -> WorkflowRunDetail {
    let iso = |minutes: i64| (now + minutes.minutes()).to_string();
    let runs = workflow_runs(now);
    let answered = |name: &str, answer: &str, from: i64, to: i64| WorkflowStep {
        status: WorkflowStepStatus::Completed,
        thread: Some(thread(name)),
        result: Some(json!(answer)),
        ended_at: Some(iso(to)),
        ..step(name, WorkflowStepKind::Agent, iso(from))
    };
    WorkflowRunDetail {
        revision: runs.revision,
        run: WorkflowRun {
            status: WorkflowRunStatus::Waiting,
            waits_on: Some(WorkflowWait::Question),
            current_steps: vec!["decision".into()],
            ..run("run-1", "Cache the list or index it?", iso(-90), iso(-20))
        },
        plan: Some(plan()),
        steps: vec![
            answered("first-answer", "Add an index first.", -90, -60),
            answered("second-answer", "Add an index and a cache.", -90, -40),
            answered("comparison", "Both start with an index.", -40, -20),
            step("decision", WorkflowStepKind::Ask, iso(-20)),
        ],
        worktrees: Vec::new(),
        result: None,
    }
}

fn plan() -> WorkflowPlan {
    let agent = |name: &str, model: &str, then: &str| WorkflowPlanStep {
        name: name.into(),
        kind: WorkflowStepKind::Agent,
        model_selection: Some(ModelSelection(
            json!({"instanceId": "codex", "model": model}),
        )),
        question: None,
        next: vec![WorkflowPath {
            when: None,
            steps: vec![then.into()],
            ends: None,
        }],
    };
    WorkflowPlan {
        start: vec!["first-answer".into(), "second-answer".into()],
        steps: vec![
            agent("first-answer", "gpt-5", "comparison"),
            agent("second-answer", "gpt-5-mini", "comparison"),
            agent("comparison", "gpt-5", "decision"),
            WorkflowPlanStep {
                name: "decision".into(),
                kind: WorkflowStepKind::Ask,
                model_selection: None,
                question: Some(WorkflowPlanQuestion {
                    title: Some("Which answer do you go with?".into()),
                    choices: choices(),
                }),
                next: vec![WorkflowPath {
                    when: None,
                    steps: Vec::new(),
                    ends: Some(WorkflowRunStatus::Completed),
                }],
            },
        ],
    }
}

fn choices() -> Vec<WorkflowChoice> {
    let choice = |value: &str, description: &str| WorkflowChoice {
        value: value.into(),
        description: Some(description.into()),
        require_reason: false,
    };
    vec![
        choice("first", "Go with the first answer."),
        choice("second", "Go with the second answer."),
        WorkflowChoice {
            require_reason: true,
            ..choice("none", "Go with neither, and say why.")
        },
    ]
}

fn run(id: &str, title: &str, started_at: String, updated_at: String) -> WorkflowRun {
    WorkflowRun {
        run_id: WorkflowRunId(id.into()),
        workflow: WORKFLOW.into(),
        version: 1,
        title: title.into(),
        subject: Some(WorkflowRunSubject {
            kind: "project".into(),
            key: PROJECT.into(),
            title: "Sample project".into(),
            url: None,
        }),
        status: WorkflowRunStatus::Running,
        detail: None,
        waits_on: None,
        current_steps: Vec::new(),
        pauses: 0,
        retired: false,
        resumes_at: None,
        started_at,
        updated_at,
        ended_at: None,
    }
}

/// A step under way since `started_at`.
fn step(name: &str, kind: WorkflowStepKind, started_at: String) -> WorkflowStep {
    WorkflowStep {
        name: name.into(),
        kind,
        status: WorkflowStepStatus::Running,
        attempts: 1,
        detail: None,
        ahead: None,
        thread: None,
        result: None,
        said: None,
        decision: None,
        started_at,
        ended_at: None,
    }
}

/// The thread the agent step `name` works in.
fn thread(name: &str) -> WorkflowThread {
    WorkflowThread {
        thread_id: ThreadId(format!("thread-{name}")),
        environment_id: None,
    }
}
