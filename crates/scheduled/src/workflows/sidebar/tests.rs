use jiff::Timestamp;
use serde_json::json;
use tern_backend::{ConnectionStatus, WorkflowEvent};
use tern_protocol::server::ServerConfig;
use tern_protocol::workflow::{WorkflowRunStatus, WorkflowRunsSnapshot};

use super::*;
use crate::testing::{step_thread, step_threads, workflow_runs};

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

/// What the list shows: each run by its place, with its threads.
fn shown<'a>(
    workflows: &'a Workflows,
    threads: &'a [ThreadShell],
) -> Vec<(Group, &'a str, Vec<&'a str>)> {
    let runs = runs(workflows, threads).into_iter();
    runs.map(|run| {
        let threads = run.threads.iter();
        let threads = threads.map(|row| row.thread.id.as_str()).collect();
        (run.group(), run.listed.run.run_id.as_str(), threads)
    })
    .collect()
}

#[test]
fn each_run_comes_with_the_threads_of_its_steps() {
    let (workflows, threads) = (server(workflow_runs(now())), step_threads(now()));
    let of_1 = vec![
        "thread-first-answer",
        "thread-second-answer",
        "thread-compare",
    ];
    assert_eq!(
        shown(&workflows, &threads),
        [
            (Group::NeedsYou, "run-1", of_1),
            (Group::NeedsYou, "run-3", vec![]),
            (
                Group::Running,
                "run-2",
                vec!["run-2-first-answer", "run-2-second-answer"]
            ),
            (
                Group::Ended,
                "run-4",
                vec!["run-4-first-answer", "run-4-second-answer"]
            ),
            (Group::Ended, "run-5", vec![]),
        ]
    );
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

#[test]
fn only_the_last_runs_that_ended_are_listed() {
    let mut sent = workflow_runs(now());
    let ended = sent.runs.iter().find(|run| run.run_id == id("run-4"));
    let ended = ended.unwrap().clone();
    sent.runs.extend((0..RECENT).map(|nth| {
        let mut run = ended.clone();
        run.run_id = id(&format!("later-{nth}"));
        run.updated_at = format!("2026-12-23T08:{:02}:00Z", 10 + nth);
        run
    }));
    let workflows = server(sent);
    let runs = runs(&workflows, &[]);
    let ended = runs.iter().filter(|run| run.group() == Group::Ended);
    let ended: Vec<_> = ended.map(|run| run.id().as_str()).collect();
    assert_eq!(ended.len(), RECENT);
    assert_eq!((ended[0], ended[RECENT - 1]), ("later-9", "later-0"));
}

#[test]
fn pinned_runs_are_over_the_others_of_their_group_and_stay_however_old() {
    let mut sent = workflow_runs(now());
    let ended = sent.runs.iter().find(|run| run.run_id == id("run-4"));
    let ended = ended.unwrap().clone();
    sent.runs.extend((0..RECENT).map(|nth| {
        let mut run = ended.clone();
        run.run_id = id(&format!("later-{nth}"));
        run.updated_at = format!("2026-12-23T08:{:02}:00Z", 10 + nth);
        run
    }));
    // The first was pinned after the last, which ended before all the others.
    for (run, pinned) in [("run-4", "08:20"), ("run-5", "08:10"), ("run-3", "07:00")] {
        let run = sent.runs.iter_mut().find(|held| held.run_id == id(run));
        run.unwrap().pinned_at = Some(format!("2026-12-23T{pinned}:00Z"));
    }
    let workflows = server(sent);
    let runs = runs(&workflows, &[]);
    let of = |group| {
        let runs = runs.iter().filter(|run| run.group() == group);
        runs.map(|run| run.id().as_str()).collect::<Vec<_>>()
    };
    assert_eq!(of(Group::NeedsYou), ["run-3", "run-1"]);
    let ended = of(Group::Ended);
    assert_eq!(ended[..3], ["run-4", "run-5", "later-9"]);
    assert_eq!(ended.len(), 2 + RECENT);
}

#[test]
fn a_run_shows_its_threads_while_it_goes_on_or_as_the_user_left_it() {
    let (workflows, threads) = (server(workflow_runs(now())), step_threads(now()));
    let runs = runs(&workflows, &threads);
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
