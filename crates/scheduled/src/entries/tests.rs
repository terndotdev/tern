use jiff::Timestamp;
use tern_core::server_events::WorkflowEvent;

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

/// The list of a server whose thread list has the fake project.
fn list<'a>(
    workflows: &'a Workflows,
    coordination: Option<&'a Coordination>,
    threads: &'a [ThreadShell],
) -> Listing<'a> {
    let place = |project: &ProjectId| (project.0 == testing::PROJECT).then_some(0);
    listing(workflows, coordination, threads, |_| true, place)
}

#[test]
fn coordinators_stand_among_the_runs_by_what_they_need() {
    let workflows = testing::shaped_workflows(now());
    let coordination = testing::coordination(now());
    let listing = list(&workflows, Some(&coordination), &[]);
    let [project] = &listing.projects[..] else {
        panic!("{:?}", listing.projects)
    };
    let of = |group| {
        let entries = project
            .entries
            .iter()
            .filter(|entry| entry.group() == group);
        ids(&entries.cloned().collect::<Vec<_>>())
    };
    assert!(of(Group::NeedsYou).contains(&testing::ASKING.to_owned()));
    assert!(of(Group::Running).contains(&"coordinator-2".to_owned()));
    assert!(project.entries.is_sorted_by_key(Entry::group));
    // What is left ended, the last to change first.
    let count = project.entries.len() + listing.ended.len();
    assert_eq!(count, workflows.list(Filter::All).len() + 3);
    let ended = listing.ended.iter();
    assert!(ended.clone().all(|entry| entry.group() == Group::Ended));
    assert!(
        listing
            .ended
            .is_sorted_by(|one, other| one.place() >= other.place())
    );
    assert!(
        ended
            .map(Entry::id)
            .any(|id| matches!(id, EntryId::Graph(_)))
    );
}

#[test]
fn a_pinned_run_is_over_the_coordinators_of_its_group_and_no_other() {
    let coordination = testing::coordination(now());
    let mut runs = testing::workflow_runs(now());
    let mut workflows = Workflows::default();
    for (revision, run) in ["run-3", "run-2", "run-5"].into_iter().enumerate() {
        runs.revision += revision as u64;
        for held in &mut runs.runs {
            held.pinned_at = (held.run_id.as_str() == run).then(|| "2026-12-01".into());
        }
        workflows.receive(WorkflowEvent::Runs(Box::new(runs.clone())));
        let listing = list(&workflows, Some(&coordination), &[]);
        let pinned = workflows.listed(&WorkflowRunId(run.into())).unwrap();
        let project = listing.projects.iter().flat_map(|project| &project.entries);
        let mut all = project.chain(&listing.ended);
        let first = all.find(|entry| entry.group() == pinned.group());
        assert_eq!(first.unwrap().id(), EntryId::Run(WorkflowRunId(run.into())));
    }
}

#[test]
fn a_run_stands_by_what_its_agents_ask() {
    let mut threads = testing::step_threads(now());
    let mut asking = threads.iter_mut();
    let asking = asking.find(|thread| thread.id.as_str() == "run-2-second-answer");
    let request = serde_json::json!({
        "id": "request-1", "kind": "command", "createdAt": "2026-12-25T08:59:00Z",
    });
    asking.unwrap().pending_runtime_request = Some(serde_json::from_value(request).unwrap());
    let workflows = testing::workflows(now());
    for (threads, group, of_run) in [(&threads[..], Group::NeedsYou, 2), (&[], Group::Running, 0)] {
        let listing = list(&workflows, None, threads);
        let run = listing.projects[0]
            .entries
            .iter()
            .find_map(|entry| match entry {
                Entry::Run(run) if run.id().as_str() == "run-2" => Some(run),
                _ => None,
            });
        let run = run.expect("the run is not in its project");
        assert_eq!((run.group(), run.threads.len()), (group, of_run));
    }
}

#[test]
fn what_goes_on_is_under_its_project_in_the_thread_lists_order() {
    let mut runs = testing::workflow_runs(now());
    let mut subject = |run: &str, kind: &str, key: &str| {
        let run = runs
            .runs
            .iter_mut()
            .find(|held| held.run_id.as_str() == run);
        let subject = run.unwrap().subject.as_mut().unwrap();
        (subject.kind, subject.key) = (kind.into(), key.into());
    };
    subject("run-1", "project", "last");
    // What GitHub started works where its steps' threads do.
    subject("run-2", "issue", "owner/name#1");
    subject("run-3", "pull_request", "owner/name#2");
    let mut workflows = Workflows::default();
    workflows.receive(WorkflowEvent::Runs(Box::new(runs)));
    let mut threads = testing::step_threads(now());
    for thread in &mut threads {
        thread.project_id = ProjectId("first".into());
    }
    let order = ["first", "last"];
    let place = |project: &ProjectId| order.iter().position(|id| *id == project.0);
    let listing = listing(&workflows, None, &threads, |_| true, place);
    let projects = listing.projects.iter();
    let projects: Vec<_> = projects
        .map(|project| (project.place, ids(&project.entries)))
        .collect();
    let of = |run: &str| vec![run.to_owned()];
    assert_eq!(
        projects,
        [
            (Some(0), of("run-2")),
            (Some(1), of("run-1")),
            (None, of("run-3")),
        ]
    );
    assert_eq!(ids(&listing.ended), ["run-4", "run-5"]);
}

#[test]
fn only_a_server_without_runs_and_coordinators_has_nothing_to_list() {
    let (nothing, coordination) = (Workflows::default(), testing::coordination(now()));
    assert!(is_empty(&nothing, None));
    assert!(!is_empty(&nothing, Some(&coordination)));
    assert!(!is_empty(&testing::workflows(now()), None));
}
