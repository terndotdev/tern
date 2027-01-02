use serde_json::json;
use tern_core::server_events::{ConnectionStatus, WorkflowEvent};
use tern_protocol::workflow::WorkflowRunStatus;

use super::*;
use crate::testing::workflow_runs;
use crate::workflows::Filter;
use crate::workflows::state::Workflows;

/// A run that ended as the `ended`th of its server's.
fn run(ended: u32) -> WorkflowRun {
    let at = format!("2026-12-23T09:{ended:02}:00.000Z");
    let runs = workflow_runs("2026-12-23T09:00:00Z".parse().unwrap());
    WorkflowRun {
        run_id: WorkflowRunId(format!("ended-{ended}")),
        status: WorkflowRunStatus::Completed,
        updated_at: at.clone(),
        ended_at: Some(at),
        ..runs.runs[0].clone()
    }
}

fn cursor(ended: u32) -> WorkflowHistoryCursor {
    let run = run(ended);
    WorkflowHistoryCursor {
        ended_at: run.updated_at,
        run_id: run.run_id,
    }
}

/// Sends the three runs that ended last of `ended`, with more behind them.
fn receive(workflows: &mut Workflows, ended: u32) {
    let runs = (ended - 2..=ended).rev().map(run);
    send(workflows, u64::from(ended), 0, runs, ended - 2);
}

/// Sends `runs`, with more behind the one that ended as the `last`th, where one
/// that had ended was changed at `changed`.
fn send(
    workflows: &mut Workflows,
    revision: u64,
    changed: u64,
    runs: impl IntoIterator<Item = WorkflowRun>,
    last: u32,
) {
    let snapshot = WorkflowRunsSnapshot {
        revision,
        workflows: Vec::new(),
        runs: runs.into_iter().collect(),
        history: Some(cursor(last)),
        history_revision: changed,
        questions: Vec::new(),
    };
    workflows.receive(WorkflowEvent::Runs(Box::new(snapshot)));
}

/// [`run`], pinned.
fn pinned(ended: u32) -> WorkflowRun {
    WorkflowRun {
        pinned_at: Some("2026-12-23T10:00:00.000Z".into()),
        ..run(ended)
    }
}

fn page(ended: impl IntoIterator<Item = u32>, next: Option<u32>) -> WorkflowHistoryPage {
    WorkflowHistoryPage {
        revision: 10,
        runs: ended.into_iter().map(run).collect(),
        next: next.map(cursor),
    }
}

fn answer(id: PageId, page: WorkflowHistoryPage) -> OlderPage {
    OlderPage {
        id,
        result: Ok(page),
    }
}

fn listed(workflows: &Workflows) -> Vec<&str> {
    let listed = workflows.list(Filter::All);
    listed.iter().map(|row| row.run.run_id.as_str()).collect()
}

fn connected() -> Workflows {
    let mut workflows = Workflows::default();
    workflows.status(&ConnectionStatus::Connected);
    workflows
}

#[test]
fn pages_come_one_at_a_time_until_there_is_no_more() {
    let mut workflows = connected();
    assert_eq!(workflows.begin_older(), None, "nothing came yet");
    receive(&mut workflows, 10);
    assert!(workflows.older().has_more());

    let (id, before) = workflows.begin_older().unwrap();
    assert_eq!(before, cursor(8));
    assert!(workflows.older().is_loading());
    assert_eq!(workflows.begin_older(), None, "one is on its way");
    workflows.take_older(answer(id, page([7, 6], Some(6))));
    assert!(!workflows.older().is_loading());

    let (id, before) = workflows.begin_older().unwrap();
    assert_eq!(before, cursor(6));
    workflows.take_older(answer(id, page([5], None)));
    assert!(!workflows.older().has_more());
    assert_eq!(workflows.begin_older(), None);
    assert_eq!(
        listed(&workflows),
        [
            "ended-10", "ended-9", "ended-8", "ended-7", "ended-6", "ended-5"
        ]
    );
    assert!(workflows.run(&WorkflowRunId("ended-5".into())).is_some());
}

#[test]
fn a_run_that_ends_leaves_no_gap_behind_it() {
    let mut workflows = connected();
    receive(&mut workflows, 10);
    let (id, _) = workflows.begin_older().unwrap();
    // It pushes one out while the page before that one is on its way.
    receive(&mut workflows, 11);
    workflows.take_older(answer(id, page([7, 6], Some(6))));
    let all = [
        "ended-11", "ended-10", "ended-9", "ended-8", "ended-7", "ended-6",
    ];
    assert_eq!(listed(&workflows), all);
    assert_eq!(workflows.begin_older().unwrap().1, cursor(6));

    // The same runs again change nothing.
    receive(&mut workflows, 11);
    assert_eq!(listed(&workflows), all);
}

#[test]
fn more_runs_than_a_snapshot_holds_start_the_pages_anew() {
    let mut workflows = connected();
    receive(&mut workflows, 10);
    let (first, _) = workflows.begin_older().unwrap();
    workflows.take_older(answer(first, page([7, 6], Some(6))));
    let (late, _) = workflows.begin_older().unwrap();

    // 11 to 13 ended while tern was away, so 11 and before are not known.
    receive(&mut workflows, 14);
    workflows.take_older(answer(late, page([5], None)));
    assert_eq!(listed(&workflows), ["ended-14", "ended-13", "ended-12"]);
    assert_eq!(workflows.begin_older().unwrap().1, cursor(12));
}

#[test]
fn older_runs_are_read_again_after_one_was_deleted_or_renamed() {
    let mut workflows = connected();
    receive(&mut workflows, 10);
    let (id, _) = workflows.begin_older().unwrap();
    workflows.take_older(answer(id, page([7, 6, 5, 4], Some(4))));
    let (late, _) = workflows.begin_older().unwrap();

    // 10, which the server sent by itself, and 6 are gone. The page on its way
    // may still have what was before.
    send(&mut workflows, 12, 12, [9, 8, 7].map(run), 7);
    assert_eq!(listed(&workflows)[..3], ["ended-9", "ended-8", "ended-7"]);
    workflows.take_older(answer(late, page([6, 3], None)));
    assert!(workflows.older().is_outdated());
    let (again, from) = workflows.begin_older().unwrap();
    assert_eq!((from, workflows.older().wanted()), (cursor(7), 4));

    // One more ends meanwhile, and pushes one out.
    send(&mut workflows, 13, 12, [11, 9, 8].map(run), 8);
    workflows.take_older(answer(again, page([5, 4, 3], Some(3))));
    assert!(!workflows.older().is_outdated());
    let left = [11, 9, 8, 7, 5, 4, 3].map(|ended| format!("ended-{ended}"));
    assert_eq!(listed(&workflows), left);
    assert_eq!(workflows.begin_older().unwrap().1, cursor(3));

    // What the server read before that brings none of them back.
    receive(&mut workflows, 10);
    assert_eq!(listed(&workflows), left);
}

#[test]
fn a_run_that_is_pinned_or_unpinned_is_there_once() {
    let mut workflows = connected();
    receive(&mut workflows, 10);
    let (id, _) = workflows.begin_older().unwrap();
    workflows.take_older(answer(id, page([7, 6, 5], None)));

    let mut runs = vec![pinned(6)];
    runs.extend([10, 9, 8].map(run));
    send(&mut workflows, 11, 11, runs, 8);
    let first = ["ended-6", "ended-10", "ended-9", "ended-8", "ended-7"];
    assert_eq!(listed(&workflows)[..5], first);
    // It was unpinned when the server read the page, and the runs come after.
    let (id, _) = workflows.begin_older().unwrap();
    workflows.take_older(answer(id, page([7, 6, 5], None)));
    assert_eq!(listed(&workflows).len(), 6);

    send(&mut workflows, 12, 12, [10, 9, 8].map(run), 8);
    let (id, _) = workflows.begin_older().unwrap();
    workflows.take_older(answer(id, page([7, 6, 5], None)));
    let all = [10, 9, 8, 7, 6, 5].map(|ended| format!("ended-{ended}"));
    assert_eq!(listed(&workflows), all);
}

#[test]
fn a_pinned_run_does_not_hide_that_others_ended_unseen() {
    let mut workflows = connected();
    let sent = |ended: [u32; 3]| ended.map(run).into_iter().chain([pinned(1)]);
    send(&mut workflows, 10, 0, sent([10, 9, 8]), 8);
    let (id, _) = workflows.begin_older().unwrap();
    workflows.take_older(answer(id, page([7, 6], None)));
    send(&mut workflows, 14, 0, sent([14, 13, 12]), 12);
    let known = ["ended-1", "ended-14", "ended-13", "ended-12"];
    assert_eq!(listed(&workflows), known);
    assert_eq!(workflows.begin_older().unwrap().1, cursor(12));
}

#[test]
fn a_page_that_did_not_come_can_be_asked_for_again() {
    let mut workflows = connected();
    receive(&mut workflows, 10);
    let mut fail = |error: RpcError| {
        let (id, before) = workflows.begin_older().unwrap();
        assert_eq!(before, cursor(8));
        assert_eq!(workflows.older().failure(), None);
        workflows.take_older(OlderPage {
            id,
            result: Err(error),
        });
        workflows.older().failure().cloned()
    };
    let refusal = json!({"message": "The disk is full.", "reason": "failed"});
    assert!(matches!(
        fail(RpcError::Failed(refusal)),
        Some(Failure::Refused(refusal)) if refusal.message == "The disk is full."
    ));
    // Being offline is said once, for all the runs.
    assert_eq!(fail(RpcError::Interrupted), None);

    workflows.status(&ConnectionStatus::Disconnected("the network went".into()));
    assert_eq!(workflows.begin_older(), None);
}
