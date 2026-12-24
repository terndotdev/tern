//! Fakes of a server's scheduled tasks and workflow runs, for tests and
//! examples that run without a server. Behind the `testing` feature.

use jiff::{Timestamp, ToSpan as _};
use serde_json::json;
use tern_backend::{ConnectionStatus, WorkflowEvent};
use tern_core::RpcError;
use tern_protocol::ids::{ProjectId, ScheduledTaskId, ThreadId, WorkflowQuestionId, WorkflowRunId};
use tern_protocol::scheduled_task::{RunStatus, Schedule, ScheduledTask, ScheduledTaskList};
use tern_protocol::shell::ModelSelection;
use tern_protocol::workflow::{
    WorkflowAgentLock, WorkflowChoice, WorkflowDecision, WorkflowDecisionOutcome,
    WorkflowErrorReason, WorkflowHistoryCursor, WorkflowHistoryPage, WorkflowPath, WorkflowPlan,
    WorkflowPlanInput, WorkflowPlanQuestion, WorkflowPlanStep, WorkflowQuestion, WorkflowReference,
    WorkflowRequestError, WorkflowRun, WorkflowRunDetail, WorkflowRunStatus, WorkflowRunSubject,
    WorkflowRunsSnapshot, WorkflowStep, WorkflowStepKind, WorkflowStepStatus, WorkflowThread,
    WorkflowWait,
};
use tern_providers_interface::ModelChoice;

use crate::workflows::older::OlderPage;
use crate::workflows::server::Answer;
use crate::workflows::state::{CommandId, Workflows};
use crate::workflows::{Command, Done, Failure};

mod library;
mod shapes;

pub use library::{
    browse_workflows, keep_definitions, take_definition_command, workflow_definition,
    workflow_definitions, workflow_library, workflow_templates,
};
pub use shapes::{
    WORKER, branching_run, joined_run, rounds_run, sequential_run, split, split_run, splitting_run,
};

/// A run of each shape.
fn shapes(now: Timestamp) -> [WorkflowRunDetail; 6] {
    [
        joined_run,
        branching_run,
        sequential_run,
        rounds_run,
        splitting_run,
        split_run,
    ]
    .map(|shape| shape(now))
}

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
        workflows: workflow_templates(),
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
                current_steps: vec!["decide".into()],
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
            name: "decide".into(),
            question_id: WorkflowQuestionId("question-1".into()),
            title: "Which answer do you go with?".into(),
            text: Some("Both agree on an index. They differ on when to add the cache.".into()),
            choices: choices(),
            references: ["first-answer", "second-answer", "compare"]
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
            current_steps: vec!["decide".into()],
            ..run("run-1", "Cache the list or index it?", iso(-90), iso(-20))
        },
        plan: Some(plan()),
        steps: vec![
            answered("first-answer", "Add an index first.", -90, -60),
            answered("second-answer", "Add an index and a cache.", -90, -40),
            answered("compare", "Both start with an index.", -40, -20),
            step("decide", WorkflowStepKind::Ask, iso(-20)),
        ],
        worktrees: Vec::new(),
        result: None,
    }
}

/// The runs that ended before those of [`workflow_runs`]: one the workflow
/// stopped and one it skipped.
pub fn older_workflow_runs(now: Timestamp) -> WorkflowHistoryPage {
    let iso = |minutes: i64| (now + minutes.minutes()).to_string();
    WorkflowHistoryPage {
        revision: 10,
        runs: vec![
            WorkflowRun {
                status: WorkflowRunStatus::Stopped,
                detail: Some("Both answers were the same.".into()),
                ended_at: Some(iso(-2_880)),
                ..run("run-6", "Tabs or spaces?", iso(-2_890), iso(-2_880))
            },
            WorkflowRun {
                status: WorkflowRunStatus::Skipped,
                ended_at: Some(iso(-4_320)),
                ..run("run-7", "Rename the crate?", iso(-4_321), iso(-4_320))
            },
        ],
        next: None,
    }
}

/// [`workflow_runs`] on a server that has [`older_workflow_runs`] too.
pub fn workflows(now: Timestamp) -> Workflows {
    let mut runs = workflow_runs(now);
    runs.history = runs.runs.last().map(|last| WorkflowHistoryCursor {
        ended_at: last.updated_at.clone(),
        run_id: last.run_id.clone(),
    });
    let mut workflows = Workflows::default();
    workflows.status(&ConnectionStatus::Connected);
    workflows.receive(WorkflowEvent::Runs(Box::new(runs)));
    workflows
}

/// `detail` as a server sends it that can change the agents of its steps.
fn with_agents(mut detail: WorkflowRunDetail) -> WorkflowRunDetail {
    use WorkflowStepStatus::{Completed, Failed, Interrupted, Queued, Running, Unknown};
    let steps = detail.plan.iter_mut().flat_map(|plan| &mut plan.steps);
    for planned in steps.filter(|step| step.kind == WorkflowStepKind::Agent) {
        let taken = detail.steps.iter().find(|step| step.name == planned.name);
        let lock = match taken.map(|taken| (taken.status, taken.attempts)) {
            _ if detail.run.status.has_ended() => Some(WorkflowAgentLock::Ended),
            None | Some((Queued, 0)) => None,
            Some((Queued, _)) => Some(WorkflowAgentLock::Retrying),
            Some((Running, _)) => Some(WorkflowAgentLock::Running),
            Some((Completed, _)) => Some(WorkflowAgentLock::Completed),
            Some((Failed | Interrupted, _)) => Some(WorkflowAgentLock::Failed),
            Some((Unknown, _)) => Some(WorkflowAgentLock::Unknown),
        };
        planned.agent_editable = lock.is_none();
        planned.agent_lock = lock;
    }
    detail
}

/// Takes in the open run as it is after `change`, which its server sends.
pub fn change_workflow_run(workflows: &mut Workflows, change: impl FnOnce(&mut WorkflowRunDetail)) {
    let held = workflows.open_run().and_then(|open| open.detail());
    if let Some(mut detail) = held.cloned() {
        detail.revision += 1;
        change(&mut detail);
        workflows.receive(WorkflowEvent::Run(Box::new(with_agents(detail))));
    }
}

/// Takes in the open run as an older server sends it, which changes the agent
/// of no step.
pub fn receive_older_workflow_run(workflows: &mut Workflows) {
    let held = workflows.open_run().and_then(|open| open.detail());
    if let Some(mut detail) = held.cloned() {
        detail.revision += 1;
        for step in detail.plan.iter_mut().flat_map(|plan| &mut plan.steps) {
            step.agent_editable = false;
            step.agent_lock = None;
        }
        workflows.receive(WorkflowEvent::Run(Box::new(detail)));
    }
}

/// [`workflows`] on a server that has a run of each shape too: one step after
/// another, branches, branches that are joined, several rounds of the same
/// steps, and an agent for each item of a list, before the list is there and
/// after. The one that branches waits for a person to approve it.
pub fn shaped_workflows(now: Timestamp) -> Workflows {
    let mut workflows = workflows(now);
    workflows.receive(WorkflowEvent::Runs(Box::new(shaped_runs(now))));
    workflows
}

fn shaped_runs(now: Timestamp) -> WorkflowRunsSnapshot {
    let mut runs = workflow_runs(now);
    let branching = branching_run(now);
    let planned = branching.plan.into_iter().flat_map(|plan| plan.steps);
    let asked = planned.filter_map(|step| step.question);
    runs.questions.push(WorkflowQuestion {
        run_id: branching.run.run_id,
        name: "approval".into(),
        question_id: WorkflowQuestionId("question-2".into()),
        title: "Merge it?".into(),
        text: Some("The review found nothing to change.".into()),
        choices: asked.flat_map(|question| question.choices).collect(),
        references: vec![WorkflowReference {
            step: "review".into(),
            thread: Some(thread("review")),
        }],
        asked_at: branching.run.updated_at,
        deadline: None,
    });
    runs.runs.splice(0..0, shapes(now).map(|shape| shape.run));
    runs
}

/// The models that the runs' agents work on, by the names tern shows.
pub fn models() -> Vec<ModelChoice> {
    let model = |slug: &str, name: &str| ModelChoice {
        instance_id: "codex".into(),
        provider: "Codex".into(),
        driver: Some("codex".into()),
        slug: slug.into(),
        name: name.into(),
        short_name: name.into(),
        is_legacy: false,
        runtime_modes: None,
        plan_mode: true,
        options: Vec::new(),
    };
    vec![model("gpt-5", "GPT-5"), model("gpt-5-mini", "GPT-5 mini")]
}

/// Opens `run` in `workflows`, or none, and answers as the server of
/// [`shaped_workflows`] would.
pub fn open_workflow_run(workflows: &mut Workflows, run: Option<WorkflowRunId>, now: Timestamp) {
    workflows.open(run.clone());
    let Some(run) = run else { return };
    workflows.receive(match workflow_run_detail(&run, now) {
        Some(detail) => WorkflowEvent::Run(Box::new(detail)),
        None => {
            let refusal = WorkflowRequestError {
                reason: WorkflowErrorReason::NotFound,
                message: "The server has no such run.".into(),
                decision: None,
            };
            WorkflowEvent::RunFailed(run, RpcError::Failed(json!(refusal)))
        }
    });
}

/// Puts `command` on its way to the server, which
/// [`answer_workflow_command`] answers for. `None` while one that acts on
/// the same is on its way.
pub fn send_workflow_command(workflows: &mut Workflows, command: Command) -> Option<CommandId> {
    workflows.begin(command)
}

/// Answers a command of [`send_workflow_command`] as the server would.
pub fn answer_workflow_command(
    workflows: &mut Workflows,
    command: CommandId,
    result: Result<Done, Failure>,
) -> Option<Done> {
    workflows.finish(Answer { command, result })
}

/// Ends the open `run-1` with `decision`, as its server tells of it: in the
/// runs, then in the run's steps.
pub fn decide_workflow_question(
    workflows: &mut Workflows,
    decision: WorkflowDecision,
    now: Timestamp,
) {
    let mut detail = workflow_run(now);
    let held = workflows.open_run().and_then(|open| open.detail());
    detail.revision = held.map_or(detail.revision, |held| held.revision) + 1;
    detail.run.status = WorkflowRunStatus::Completed;
    detail.run.waits_on = None;
    detail.run.current_steps.clear();
    detail.run.ended_at = Some(decision.at.clone());
    if let Some(step) = detail.steps.last_mut() {
        step.status = WorkflowStepStatus::Completed;
        step.ended_at = Some(decision.at.clone());
        step.decision = Some(decision);
    }
    let mut runs = workflow_runs(now);
    runs.revision = detail.revision;
    runs.questions.clear();
    for run in &mut runs.runs {
        if run.run_id == detail.run.run_id {
            *run = detail.run.clone();
        }
    }
    workflows.receive(WorkflowEvent::Runs(Box::new(runs)));
    workflows.receive(WorkflowEvent::Run(Box::new(with_agents(detail))));
}

/// Asks for the older runs and answers with [`older_workflow_runs`].
pub fn load_older_workflow_runs(workflows: &mut Workflows, now: Timestamp) {
    if let Some((id, _)) = workflows.begin_older() {
        workflows.take_older(OlderPage {
            id,
            result: Ok(older_workflow_runs(now)),
        });
    }
}

/// One of [`workflow_runs`] with its plan and steps, or a run of each shape.
/// `None` for one that is neither.
pub fn workflow_run_detail(id: &WorkflowRunId, now: Timestamp) -> Option<WorkflowRunDetail> {
    known_run(id, now).map(with_agents)
}

fn known_run(id: &WorkflowRunId, now: Timestamp) -> Option<WorkflowRunDetail> {
    let iso = |minutes: i64| (now + minutes.minutes()).to_string();
    let runs = workflow_runs(now);
    let Some(run) = runs.runs.into_iter().find(|run| run.run_id == *id) else {
        let mut shapes = shapes(now).into_iter();
        return shapes.find(|shape| shape.run.run_id == *id);
    };
    let agent = |name: &str, status, from: i64, to: Option<i64>| WorkflowStep {
        status,
        thread: Some(thread(name)),
        ended_at: to.map(iso),
        ..step(name, WorkflowStepKind::Agent, iso(from))
    };
    use WorkflowStepStatus::{Completed, Failed, Running};
    let steps = match id.as_str() {
        "run-1" => return Some(workflow_run(now)),
        "run-2" => vec![
            agent("first-answer", Running, -6, None),
            agent("second-answer", Running, -6, None),
        ],
        "run-3" => vec![
            agent("first-answer", Completed, -50, Some(-46)),
            WorkflowStep {
                detail: run.detail.clone(),
                ..agent("second-answer", Failed, -50, Some(-45))
            },
        ],
        "run-4" => vec![
            agent("first-answer", Completed, -360, Some(-350)),
            agent("second-answer", Completed, -360, Some(-345)),
            agent("compare", Completed, -345, Some(-340)),
            WorkflowStep {
                status: Completed,
                decision: Some(WorkflowDecision {
                    outcome: WorkflowDecisionOutcome::Answered,
                    choice: Some("first".into()),
                    reason: None,
                    by: None,
                    at: iso(-300),
                }),
                ended_at: Some(iso(-300)),
                ..step("decide", WorkflowStepKind::Ask, iso(-340))
            },
        ],
        _ => vec![
            agent("first-answer", Completed, -1_500, Some(-1_490)),
            WorkflowStep {
                detail: Some("cancelled".into()),
                ..agent("second-answer", Failed, -1_500, Some(-1_440))
            },
        ],
    };
    Some(WorkflowRunDetail {
        revision: runs.revision,
        run,
        plan: Some(plan()),
        steps,
        result: None,
        worktrees: Vec::new(),
    })
}

/// The plan a server makes of a second opinion that `asked` for one, as its
/// template builds it.
pub fn second_opinion_plan(asked: &WorkflowPlanInput) -> WorkflowPlan {
    let step = |name: &str, kind, next| WorkflowPlanStep {
        name: name.into(),
        kind,
        model_selection: None,
        access: None,
        agent_editable: false,
        agent_lock: None,
        fan_out: None,
        question: None,
        next,
    };
    let agent = |name: &str, model: &str, then: &str| WorkflowPlanStep {
        model_selection: asked.input.get(model).cloned().map(ModelSelection),
        ..step(
            name,
            WorkflowStepKind::Agent,
            vec![WorkflowPath {
                when: None,
                steps: vec![then.into()],
                ends: None,
            }],
        )
    };
    let choices = ["first", "second", "synthesis", "none"];
    let ends = |when: Option<&str>, ends| WorkflowPath {
        when: when.map(str::to_owned),
        steps: Vec::new(),
        ends: Some(ends),
    };
    let decided = choices.map(|choice| ends(Some(choice), WorkflowRunStatus::Completed));
    let undecided = ends(None, WorkflowRunStatus::Stopped);
    WorkflowPlan {
        start: vec!["first-answer".into(), "second-answer".into()],
        steps: vec![
            agent("first-answer", "firstModel", "compare"),
            agent("second-answer", "secondModel", "compare"),
            agent("compare", "comparisonModel", "decide"),
            WorkflowPlanStep {
                question: Some(WorkflowPlanQuestion {
                    title: Some("Which answer do you go with?".into()),
                    choices: choices
                        .map(|value| WorkflowChoice {
                            value: value.into(),
                            description: None,
                            require_reason: false,
                        })
                        .into(),
                }),
                ..step(
                    "decide",
                    WorkflowStepKind::Ask,
                    decided.into_iter().chain([undecided]).collect(),
                )
            },
        ],
    }
}

fn plan() -> WorkflowPlan {
    let agent = |name: &str, model: &str, then: &str| WorkflowPlanStep {
        name: name.into(),
        kind: WorkflowStepKind::Agent,
        model_selection: Some(ModelSelection(
            json!({"instanceId": "codex", "model": model}),
        )),
        access: None,
        agent_editable: false,
        agent_lock: None,
        fan_out: None,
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
            agent("first-answer", "gpt-5", "compare"),
            agent("second-answer", "gpt-5-mini", "compare"),
            agent("compare", "gpt-5", "decide"),
            WorkflowPlanStep {
                name: "decide".into(),
                kind: WorkflowStepKind::Ask,
                model_selection: None,
                access: None,
                agent_editable: false,
                agent_lock: None,
                fan_out: None,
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
        choice("first", "The first answer, by gpt-5."),
        choice("second", "The second answer, by gpt-5-mini."),
        choice("synthesis", "What the comparison makes of both answers."),
        // The template asks no reason for any of its choices. Here one needs
        // it, as in tern's other workflows.
        WorkflowChoice {
            require_reason: true,
            ..choice("none", "None of them. The run ends here.")
        },
    ]
}

fn run(id: &str, title: &str, started_at: String, updated_at: String) -> WorkflowRun {
    WorkflowRun {
        run_id: WorkflowRunId(id.into()),
        workflow: WORKFLOW.into(),
        version: 1,
        definition_hash: None,
        title: title.into(),
        subject: Some(WorkflowRunSubject {
            kind: "project".into(),
            key: PROJECT.into(),
            title: "Sample project".into(),
            url: None,
        }),
        coordinator: None,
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
