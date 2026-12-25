use serde_json::json;
use tern_protocol::ids::ProjectId;
use tern_protocol::shell::ModelSelection;

use super::*;

fn id(name: &str) -> ThreadId {
    ThreadId(name.to_owned())
}

/// `thread`, which `by` launched, or a person started without one.
fn start(thread: &str, by: Option<&str>) -> Start {
    Start {
        thread: id(thread),
        origin: by.map_or(Origin::Person, |by| {
            Origin::Agent(id(by), CoordinationOrigin::Launched)
        }),
    }
}

/// A thread created `at` that many minutes, neither settled nor of a workflow.
fn member(name: &str, at: usize, status: CoordinationStatus) -> Member {
    Member {
        thread: CoordinationThread {
            thread_id: id(name),
            project_id: ProjectId("p".to_owned()),
            title: name.to_owned(),
            started_by: None,
            origin: None,
            status,
            waits_on: None,
            asks: Vec::new(),
            model_selection: ModelSelection(json!({})),
            branch: None,
            worktree_path: None,
            pull_requests: Vec::new(),
            issues: Vec::new(),
            error: None,
            created_at: format!("2026-12-25T00:{at:02}:00.000Z"),
            started_at: None,
            ended_at: None,
        },
        settled: false,
        workflow_step: false,
    }
}

/// The threads of `rows`, each with who started it, started a minute apart.
fn forest(rows: &[(&str, Option<&str>, CoordinationStatus)]) -> Forest {
    let mut forest = Forest::default();
    let starts = rows.iter().map(|(name, by, _)| start(name, *by));
    forest.learn(starts.collect());
    for (at, (name, _, status)) in rows.iter().enumerate() {
        forest.put(id(name), Some(member(name, at, *status)));
    }
    forest
}

/// Each thread of `graph` with the one that started it.
fn shape(graph: &CoordinationGraph) -> Vec<(&str, Option<&str>)> {
    let threads = graph.threads.iter();
    threads
        .map(|thread| {
            let by = thread.started_by.as_ref().map(ThreadId::as_str);
            (thread.thread_id.as_str(), by)
        })
        .collect()
}

#[test]
fn workers_are_known_by_the_thread_that_started_them_however_deep() {
    use CoordinationStatus::{Completed, Running};
    let forest = forest(&[
        ("alone", None, Running),
        ("lead", None, Running),
        ("one", Some("lead"), Running),
        ("two", Some("lead"), Completed),
        ("below-one", Some("one"), Running),
    ]);
    let graphs = forest.graphs();
    let [graph] = &graphs[..] else {
        panic!("one graph: {graphs:?}");
    };
    assert_eq!(graph.coordinator_id, id("lead"));
    assert_eq!(
        shape(graph),
        [
            ("lead", None),
            ("one", Some("lead")),
            ("two", Some("lead")),
            ("below-one", Some("one")),
        ]
    );
    let origins: Vec<_> = graph.threads.iter().map(|thread| thread.origin).collect();
    let launched = Some(CoordinationOrigin::Launched);
    assert_eq!(origins, [None, launched, launched, launched]);
}

#[test]
fn a_worker_whose_starter_was_archived_goes_to_the_thread_before_it() {
    use CoordinationStatus::{Completed, Running};
    let mut forest = forest(&[
        ("lead", None, Running),
        ("one", Some("lead"), Completed),
        ("below-one", Some("one"), Running),
    ]);
    assert!(forest.put(id("one"), None));
    assert_eq!(
        shape(&forest.graphs()[0]),
        [("lead", None), ("below-one", Some("lead"))]
    );
    // Without a thread above it, a worker alone is no graph.
    assert!(forest.put(id("lead"), None));
    assert_eq!(forest.graphs(), []);
    assert!(!forest.put(id("lead"), None));
}

#[test]
fn a_settled_coordinator_shows_only_while_a_worker_has_something_left_to_do() {
    use CoordinationStatus::{Blocked, Completed};
    let mut forest = forest(&[("lead", None, Completed), ("one", Some("lead"), Completed)]);
    assert_eq!(forest.graphs().len(), 1);
    let settled = Member {
        settled: true,
        ..member("lead", 0, Completed)
    };
    forest.put(id("lead"), Some(settled));
    assert_eq!(forest.graphs(), []);
    forest.put(id("one"), Some(member("one", 1, Blocked)));
    assert_eq!(forest.graphs().len(), 1);
}

#[test]
fn the_steps_of_a_workflow_run_lead_no_graph() {
    use CoordinationStatus::Running;
    let mut forest = forest(&[("step", None, Running), ("one", Some("step"), Running)]);
    let step = Member {
        workflow_step: true,
        ..member("step", 0, Running)
    };
    forest.put(id("step"), Some(step));
    assert_eq!(forest.graphs(), []);
}

#[test]
fn the_oldest_finished_workers_make_way_but_none_with_something_left_to_do() {
    use CoordinationStatus::{Completed, Running};
    let names: Vec<String> = (0..FINISHED_WORKERS + 4)
        .map(|at| format!("worker-{at}"))
        .collect();
    let mut rows = vec![("lead", None, Running)];
    let workers = names.iter().enumerate();
    rows.extend(workers.map(|(at, name)| {
        // The first still works, and the second started one that does.
        let status = if at == 0 { Running } else { Completed };
        (name.as_str(), Some("lead"), status)
    }));
    rows.push(("below", Some("worker-1"), Running));
    let forest = forest(&rows);
    let graph = &forest.graphs()[0];
    let shown: Vec<&str> = shape(graph).into_iter().map(|(name, _)| name).collect();
    assert_eq!(graph.older, 2);
    assert_eq!(shown[..4], ["lead", "worker-0", "worker-1", "worker-4"]);
    assert_eq!(shown.last(), Some(&"below"));
}

#[test]
fn a_thread_says_who_started_it_once_its_first_message_is_there() {
    let mut forest = Forest::default();
    let not_yet = Start {
        thread: id("one"),
        origin: Origin::NotSaid,
    };
    assert_eq!(forest.learn(vec![not_yet]), HashSet::new());
    assert!(forest.is_unknown(&id("one")));
    let both = HashSet::from([id("one"), id("lead")]);
    assert_eq!(forest.learn(vec![start("one", Some("lead"))]), both);
    assert!(forest.takes_part(&id("lead")) && !forest.is_unknown(&id("one")));
    // The thread that started it is known to lead, so only the worker is new.
    assert_eq!(
        forest.learn(vec![start("two", Some("lead"))]),
        HashSet::from([id("two")])
    );
}

#[test]
fn threads_whose_rows_go_in_a_circle_are_no_graph() {
    use CoordinationStatus::Running;
    let mut forest = forest(&[("a", Some("b"), Running), ("b", Some("a"), Running)]);
    assert_eq!(forest.graphs(), []);
    forest.put(id("b"), None);
    forest.learn(vec![start("a", Some("b"))]);
    assert_eq!(forest.graphs(), []);
}
