use jiff::Timestamp;
use tern_backend::WorkflowEvent;

use super::*;
use crate::testing;

fn now() -> Timestamp {
    "2026-12-25T09:00:00.000Z".parse().unwrap()
}

fn ids(entries: &[Entry]) -> Vec<String> {
    let id = |entry: &Entry| match entry.id() {
        EntryId::Run(run) => run.to_string(),
        EntryId::Graph(coordinator) => coordinator.to_string(),
    };
    entries.iter().map(id).collect()
}

#[test]
fn coordinators_stand_among_the_runs_by_what_they_need() {
    let workflows = testing::shaped_workflows(now());
    let coordination = testing::coordination(now());
    let list = |filter| list(&workflows, Some(&coordination), filter);
    for (filter, coordinator) in [
        (Filter::NeedsYou, testing::ASKING),
        (Filter::Running, "coordinator-2"),
    ] {
        let entries = list(filter);
        assert!(ids(&entries).contains(&coordinator.to_owned()));
        assert!(entries.len() > workflows.list(filter).len());
        let changed: Vec<&str> = entries.iter().map(Entry::changed_at).collect();
        assert!(changed.is_sorted_by(|one, next| one >= next), "{changed:?}");
    }
    let all = list(Filter::All);
    assert_eq!(all.len(), workflows.list(Filter::All).len() + 3);
    assert!(all.is_sorted_by_key(Entry::group));
}

#[test]
fn the_list_opens_with_what_needs_the_user_or_shows_the_open_coordinator() {
    let nothing = crate::workflows::state::Workflows::default();
    let mut coordination = testing::coordination(now());
    let opening = |coordination: &Coordination| opening_filter(&nothing, Some(coordination));
    assert_eq!(opening(&coordination), Filter::NeedsYou);
    coordination.open(Some(ThreadId("coordinator-2".into())));
    assert_eq!(opening(&coordination), Filter::Running);
    coordination.open(Some(ThreadId("coordinator-3".into())));
    assert_eq!(opening(&coordination), Filter::All);
    coordination.open(None);
    testing::remove_graph(&mut coordination, testing::ASKING);
    assert_eq!(opening(&coordination), Filter::Running);
    assert_eq!(opening_filter(&nothing, None), Filter::All);

    let mut workflows = crate::workflows::state::Workflows::default();
    let runs = testing::workflow_runs(now());
    workflows.receive(WorkflowEvent::Runs(Box::new(runs)));
    testing::open_workflow_run(&mut workflows, Some(WorkflowRunId("run-2".into())), now());
    let opening = opening_filter(&workflows, Some(&coordination));
    assert_eq!(opening, workflows.opening_filter());
}
