use jiff::Timestamp;
use serde_json::json;
use tern_core::RpcError;
use tern_core::server_events::{ConnectionStatus, WorkflowEvent};
use tern_protocol::server::ServerConfig;
use tern_protocol::workflow::{WorkflowRunStatus, WorkflowRunsSnapshot};

use super::*;
use crate::testing::{step_thread, step_threads, subagent_thread, workflow_runs};

fn now() -> Timestamp {
    "2026-12-23T09:00:00Z".parse().unwrap()
}

fn id(run: &str) -> WorkflowRunId {
    WorkflowRunId(run.into())
}

/// The server `home` with `runs`.
fn server(runs: WorkflowRunsSnapshot) -> Workflows {
    let config: ServerConfig = serde_json::from_value(json!({
        "providers": [],
        "environment": {
            "environmentId": "home",
            "capabilities": {"workflows": true},
        },
    }))
    .unwrap();
    let mut workflows = Workflows::default();
    workflows.status(&ConnectionStatus::Connected);
    workflows.config(&config);
    workflows.receive(WorkflowEvent::Runs(Box::new(runs)));
    workflows
}

/// Has the agent of `thread` ask the user something.
fn ask(threads: &mut [ThreadShell], thread: &str) {
    let asking = threads.iter_mut().find(|held| held.id.as_str() == thread);
    let request =
        json!({"id": "request-1", "kind": "command", "createdAt": "2026-12-23T08:59:00Z"});
    asking.unwrap().pending_runtime_request = Some(serde_json::from_value(request).unwrap());
}

#[test]
fn each_run_comes_with_the_threads_of_its_steps() {
    let (workflows, threads) = (server(workflow_runs(now())), step_threads(now()));
    let of = |run: &str| {
        let mut runs = with_threads(&workflows, &threads);
        let run = runs.find(|held| *held.id() == id(run)).unwrap();
        let threads = run.threads.iter();
        threads
            .map(|row| row.thread.id.to_string())
            .collect::<Vec<_>>()
    };
    let of_1 = [
        "thread-first-answer",
        "thread-second-answer",
        "thread-compare",
    ];
    assert_eq!(of("run-1"), of_1);
    assert_eq!(of("run-4"), ["run-4-first-answer", "run-4-second-answer"]);
    assert!(of("run-3").is_empty());
    let of_2 = threads_of(&workflows, &id("run-2"), &threads);
    let steps: Vec<_> = of_2.iter().map(|row| (row.step, row.state)).collect();
    assert_eq!(
        steps,
        [
            ("first-answer", StepState::Working),
            ("second-answer", StepState::Working)
        ]
    );
}

#[test]
fn threads_of_another_server_and_archived_ones_stay_out() {
    let workflows = server(workflow_runs(now()));
    let mut elsewhere = step_thread("elsewhere", "run-2", "first-answer", 3, now());
    elsewhere.workflow_run.as_mut().unwrap().environment_id = "away".into();
    let mut archived = step_thread("archived", "run-2", "first-answer", 2, now());
    archived.archived_at = Some("2026-12-23T08:59:00Z".into());
    let retried = step_thread("retried", "run-2", "first-answer", 1, now());
    let threads = [elsewhere, archived, retried];
    let of_2 = threads_of(&workflows, &id("run-2"), &threads);
    let ids: Vec<_> = of_2.iter().map(|row| row.thread.id.as_str()).collect();
    assert_eq!(ids, ["retried"]);
}

#[test]
fn a_run_whose_agent_asks_something_needs_a_person() {
    let (workflows, mut threads) = (server(workflow_runs(now())), step_threads(now()));
    let counts = |needs_you, running| Live { needs_you, running };
    assert_eq!(live(&workflows, &threads), counts(2, 1));

    ask(&mut threads, "run-2-second-answer");
    assert_eq!(live(&workflows, &threads), counts(3, 0));
    let asking = run(&workflows, &id("run-2"), &threads).unwrap();
    assert_eq!(
        (asking.group(), asking.state()),
        (Group::NeedsYou, State::NeedsYou)
    );
    assert_eq!(asking.threads[1].state, StepState::NeedsYou);

    // A run that ended waits for no one, whatever its agents left behind.
    ask(&mut threads, "run-4-first-answer");
    assert_eq!(live(&workflows, &threads), counts(3, 0));
}

#[test]
fn nothing_goes_on_once_every_run_ended_or_the_server_is_gone() {
    let threads = step_threads(now());
    let mut runs = workflow_runs(now());
    let mut workflows = server(runs.clone());
    workflows.status(&ConnectionStatus::Disconnected("the network went".into()));
    assert_eq!(live(&workflows, &threads), Live::default());

    runs.questions.clear();
    for run in &mut runs.runs {
        run.status = WorkflowRunStatus::Completed;
        run.ended_at = Some(run.updated_at.clone());
    }
    let workflows = server(runs);
    assert_eq!(live(&workflows, &threads), Live::default());
}

/// A subagent of a step's agent was a row beside the step's own, under the step's
/// name, and its run needed a person for what it asked.
#[test]
fn a_subagent_of_a_steps_agent_is_none_of_the_runs_threads() {
    let (workflows, steps) = (server(workflow_runs(now())), step_threads(now()));
    let changes: [fn(&mut ThreadShell); 3] = [
        |_| {},
        |subagent| {
            let id = subagent.id.to_string();
            ask(std::slice::from_mut(subagent), &id);
        },
        |subagent| subagent.status = ShellThreadStatus::Failed,
    ];
    for change in changes {
        let mut threads = steps.clone();
        threads.extend(steps.iter().map(|step| {
            let mut subagent = subagent_thread(&format!("{}-subagent", step.id), step);
            change(&mut subagent);
            subagent
        }));
        let runs = |threads| with_threads(&workflows, threads).collect::<Vec<_>>();
        assert_eq!(runs(&threads), runs(&steps));
        for listed in runs(&steps) {
            let found = run(&workflows, listed.id(), &threads);
            assert_eq!(found.as_ref(), Some(&listed));
            let of_run = threads_of(&workflows, listed.id(), &threads);
            assert_eq!(of_run, listed.threads);
        }
        assert_eq!(live(&workflows, &threads), live(&workflows, &steps));
        assert_eq!(current(&workflows, &threads), current(&workflows, &steps));
    }
}

#[test]
fn a_run_can_be_deleted_with_the_threads_of_its_steps_and_their_subagents() {
    let workflows = server(workflow_runs(now()));
    let first = step_thread("first", "run-2", "first-answer", 6, now());
    let second = step_thread("second", "run-2", "second-answer", 4, now());
    let mut subagent = subagent_thread("subagent", &first);
    subagent.created_at = (now() - jiff::Span::new().minutes(5)).to_string();
    let mut archived = subagent_thread("archived", &first);
    archived.archived_at = Some("2026-12-23T08:59:00Z".into());
    let mut elsewhere = subagent_thread("elsewhere", &first);
    elsewhere.workflow_run.as_mut().unwrap().environment_id = "away".into();
    let other = step_thread("other", "run-4", "first-answer", 3, now());
    let threads = [second, subagent, archived, elsewhere, other, first];
    let deletable = deletable_threads(&workflows, &id("run-2"), &threads);
    let deletable: Vec<_> = deletable.iter().map(ThreadId::as_str).collect();
    assert_eq!(deletable, ["first", "subagent", "second"]);
}

/// The ids of [`current_threads`], sorted.
fn current(workflows: &Workflows, threads: &[ThreadShell]) -> Vec<String> {
    let current = current_threads(workflows, threads).into_iter();
    let mut current: Vec<_> = current.map(|id| id.to_string()).collect();
    current.sort();
    current
}

/// The thread `id` of `step` in `run-2`, made `made` minutes ago, whose agent
/// failed `failed` minutes ago.
fn failed_thread(id: &str, step: &str, made: i64, failed: i64) -> ThreadShell {
    let at = now() - jiff::Span::new().minutes(failed);
    ThreadShell {
        status: ShellThreadStatus::Failed,
        latest_run_completed_at: Some(at.to_string()),
        ..step_thread(id, "run-2", step, made, now())
    }
}

/// `run-2` as `status` and at `steps`, on its server.
fn run_2(status: WorkflowRunStatus, steps: &[&str]) -> Workflows {
    let mut runs = workflow_runs(now());
    let mut held = runs.runs.iter_mut();
    let run = held.find(|run| run.run_id == id("run-2")).unwrap();
    run.status = status;
    run.current_steps = steps.iter().map(|step| (*step).to_owned()).collect();
    if status.has_ended() {
        run.ended_at = Some(run.updated_at.clone());
    }
    server(runs)
}

#[test]
fn the_threads_of_a_run_are_current_until_it_ends() {
    let threads = [
        step_thread("works", "run-2", "first-answer", 6, now()),
        failed_thread("failed", "second-answer", 5, 1),
    ];
    let steps = ["first-answer", "second-answer"];
    let paused = run_2(WorkflowRunStatus::Paused, &steps);
    assert_eq!(current(&paused, &threads), ["failed", "works"]);
    for ended in [
        WorkflowRunStatus::Completed,
        WorkflowRunStatus::Stopped,
        WorkflowRunStatus::Skipped,
        WorkflowRunStatus::Cancelled,
    ] {
        assert!(
            current(&run_2(ended, &[]), &threads).is_empty(),
            "{ended:?}"
        );
    }
}

#[test]
fn a_failure_is_current_until_the_step_is_tried_again() {
    let failed = failed_thread("failed", "first-answer", 6, 3);
    let made = |id: &str, step: &str, minutes: i64| step_thread(id, "run-2", step, minutes, now());
    let at = |steps: &[&str], threads: &[ThreadShell]| {
        current(&run_2(WorkflowRunStatus::Paused, steps), threads)
    };
    // Resumed, the run is past it, also while the step waits for its turn.
    let resumed = run_2(WorkflowRunStatus::Waiting, &["first-answer"]);
    assert!(current(&resumed, std::slice::from_ref(&failed)).is_empty());

    // Another agent tried the step again, and the run paused on that one.
    let again = failed_thread("again", "first-answer", 2, 1);
    let threads = [failed.clone(), again];
    assert_eq!(at(&["first-answer"], &threads), ["again"]);

    // The thread of a step beside it was only slow to be made.
    let beside = [failed.clone(), made("beside", "second-answer", 2)];
    let steps = ["first-answer", "second-answer"];
    assert_eq!(at(&steps, &beside), ["beside", "failed"]);

    // A later step went on in the thread of one that was done, and failed there
    // after others had been made. Then another agent tried it again.
    let mut threads = vec![failed, made("review", "review", 4)];
    assert_eq!(at(&["fix"], &threads), ["failed", "review"]);
    threads.push(made("fix", "fix", 2));
    assert_eq!(at(&["fix"], &threads), ["fix", "review"]);
}

#[test]
fn only_the_steps_of_runs_the_server_told_of_are_current() {
    let threads = [failed_thread("failed", "first-answer", 6, 3)];
    let paused = || run_2(WorkflowRunStatus::Paused, &["first-answer"]);
    let mut workflows = paused();
    // The threads from before the connection was lost stay too.
    workflows.status(&ConnectionStatus::Disconnected("the network went".into()));
    assert_eq!(current(&workflows, &threads), ["failed"]);

    let failure = RpcError::Closed("the stream ended".into());
    let mut workflows = paused();
    workflows.receive(WorkflowEvent::RunsFailed(failure));
    assert!(current(&workflows, &threads).is_empty());
    assert!(current(&Workflows::default(), &threads).is_empty());

    let mut elsewhere = threads.clone();
    elsewhere[0].workflow_run.as_mut().unwrap().environment_id = "away".into();
    assert!(current(&paused(), &elsewhere).is_empty());
}

#[test]
fn a_run_shows_its_threads_while_it_goes_on_or_as_the_user_left_it() {
    let (workflows, threads) = (server(workflow_runs(now())), step_threads(now()));
    let runs: Vec<_> = with_threads(&workflows, &threads).collect();
    let open = |run: &str, folds: &Folds, shown: Option<&str>| {
        let shown = shown.map(|shown| ThreadId(shown.into()));
        let run = runs.iter().find(|held| *held.id() == id(run)).unwrap();
        run.is_open(folds, shown.as_ref())
    };
    let mut folds = Folds::default();
    assert!(open("run-2", &folds, None));
    assert!(!open("run-4", &folds, None));
    assert!(open("run-4", &folds, Some("run-4-first-answer")));

    folds.set(Fold::Run(id("run-2")), false);
    folds.set(Fold::Run(id("run-4")), true);
    assert!(!open("run-2", &folds, Some("run-2-first-answer")));
    assert!(open("run-4", &folds, None));
}

#[test]
fn what_goes_on_shows_until_the_user_folds_it_and_the_rest_once_they_open_it() {
    let mut folds = Folds::default();
    let project = Fold::Project("garden".into());
    let open = |folds: &Folds| {
        [&project, &Fold::NoProject, &Fold::Schedules, &Fold::Ended].map(|fold| folds.is_open(fold))
    };
    assert_eq!(open(&folds), [true, true, false, false]);
    folds.set(project.clone(), false);
    folds.set(Fold::Ended, true);
    assert_eq!(open(&folds), [false, true, false, true]);
}
