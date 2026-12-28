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
        let places: Vec<_> = entries.iter().map(Entry::place).collect();
        assert!(places.is_sorted_by(|one, next| one >= next), "{places:?}");
    }
    let all = list(Filter::All);
    assert_eq!(all.len(), workflows.list(Filter::All).len() + 3);
    assert!(all.is_sorted_by_key(Entry::group));
}

#[test]
fn a_pinned_run_is_over_the_coordinators_of_its_group_and_no_other() {
    let coordination = testing::coordination(now());
    let mut runs = testing::workflow_runs(now());
    let mut workflows = crate::workflows::state::Workflows::default();
    for (revision, run) in ["run-3", "run-2", "run-5"].into_iter().enumerate() {
        runs.revision += revision as u64;
        for held in &mut runs.runs {
            held.pinned_at = (held.run_id.as_str() == run).then(|| "2026-12-01".into());
        }
        workflows.receive(WorkflowEvent::Runs(Box::new(runs.clone())));
        let entries = list(&workflows, Some(&coordination), Filter::All);
        assert!(entries.is_sorted_by_key(Entry::group));
        let pinned = workflows.listed(&WorkflowRunId(run.into())).unwrap();
        let first = entries.iter().find(|entry| entry.group() == pinned.group());
        assert_eq!(first.unwrap().id(), EntryId::Run(WorkflowRunId(run.into())));
    }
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
