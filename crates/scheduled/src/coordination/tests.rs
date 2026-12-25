use serde_json::json;
use tern_core::RpcError;
use tern_protocol::coordination::CoordinationOrigin;

use super::*;
use crate::testing::{self, ASKING, coordination_thread};

fn now() -> Timestamp {
    "2026-12-25T09:00:00.000Z".parse().unwrap()
}

fn id(thread: &str) -> ThreadId {
    ThreadId(thread.into())
}

/// A graph of the coordinator `lead`, whose threads are `workers` with who
/// started each and what each is at.
fn graph(workers: &[(&str, &str, CoordinationStatus)]) -> CoordinationGraph {
    let lead = coordination_thread("lead", None, CoordinationStatus::Completed, 90, now());
    let workers = workers.iter().enumerate().map(|(at, (id, by, status))| {
        let minutes = 80 - i64::try_from(at).unwrap();
        coordination_thread(id, Some(by), *status, minutes, now())
    });
    CoordinationGraph {
        coordinator_id: id("lead"),
        threads: std::iter::once(lead).chain(workers).collect(),
        older: 0,
    }
}

const METRICS: Metrics = Metrics {
    step_width: 200.,
    step_height: 72.,
    column_gap: 40.,
    row_gap: 28.,
};

/// Each thread's column and row in the flow of `graph`.
fn places(graph: &CoordinationGraph) -> Vec<(String, f32, f32)> {
    let flow = Graph::of(graph).unwrap().flow(&METRICS);
    let nodes = flow.nodes.iter();
    nodes
        .map(|node| (node.step.thread_id.0.clone(), node.x / 240., node.y / 100.))
        .collect()
}

#[test]
fn a_graph_changes_as_its_server_says_and_what_is_open_stays_open() {
    let mut coordination = testing::coordination(now());
    coordination.open(Some(id(ASKING)));
    let mut changed = testing::asking_graph(now());
    changed.threads.push(coordination_thread(
        "one-more",
        Some(ASKING),
        CoordinationStatus::Running,
        0,
        now(),
    ));
    testing::receive_graph(&mut coordination, changed.clone());
    assert_eq!(coordination.graphs().count(), 3);
    let open = coordination.open_graph().unwrap();
    assert_eq!(open.worker_count(), changed.threads.len() - 1);
    testing::receive_graph(
        &mut coordination,
        graph(&[("one", "lead", CoordinationStatus::Idle)]),
    );
    assert_eq!(coordination.graphs().count(), 4);

    testing::remove_graph(&mut coordination, "lead");
    assert_eq!(coordination.graphs().count(), 3);
    assert!(coordination.open_graph().is_some());
    testing::remove_graph(&mut coordination, ASKING);
    assert!(coordination.open_graph().is_none());
    // It does not come back on screen by itself.
    testing::receive_graph(&mut coordination, changed);
    assert!(coordination.open_graph().is_none());
}

#[test]
fn what_came_stays_while_the_connection_is_down_but_not_on_another_server() {
    let mut coordination = testing::coordination(now());
    coordination.status(&ConnectionStatus::Disconnected("lost".into()));
    assert!(coordination.is_stale() && !coordination.is_on_its_way());
    assert_eq!(coordination.graphs().count(), 3);
    coordination.status(&ConnectionStatus::Connected);
    coordination.config(&testing::coordination_config(true));
    assert_eq!(coordination.graphs().count(), 3);
    assert_eq!(coordination.standing(), &Standing::Loading);

    coordination.receive(CoordinationEvent::Failed(RpcError::Interrupted));
    assert!(matches!(coordination.standing(), Standing::Failed(_)));
    let refusal = json!({"_tag": "CoordinationReadError", "message": "The disk is full."});
    coordination.receive(CoordinationEvent::Failed(RpcError::Failed(refusal)));
    let said = Failure::Failed("The disk is full.".into());
    assert_eq!(coordination.standing(), &Standing::Failed(said));
    assert!(coordination.threads().is_some());

    coordination.config(&testing::coordination_config(false));
    assert_eq!(coordination.standing(), &Standing::Unsupported);
    assert_eq!(coordination.graphs().count(), 0);
    assert!(coordination.threads().is_none());
}

#[test]
fn a_server_without_coordinators_is_known_to_have_none_while_it_connects_again() {
    let mut coordination = Coordination::default();
    coordination.status(&ConnectionStatus::Connected);
    coordination.config(&testing::coordination_config(true));
    assert!(coordination.is_on_its_way() && coordination.threads().is_none());
    coordination.receive(CoordinationEvent::Item(CoordinationItem::Snapshot {
        sequence: 1,
        graphs: Vec::new(),
    }));
    for status in [
        ConnectionStatus::Disconnected("lost".into()),
        ConnectionStatus::Connected,
    ] {
        coordination.status(&status);
        coordination.config(&testing::coordination_config(true));
        assert!(coordination.is_stale() && !coordination.is_on_its_way());
        // What comes up meanwhile is news to the user.
        assert!(coordination.threads().is_some());
    }
}

#[test]
fn a_coordinator_needs_the_user_or_goes_on_as_long_as_one_of_its_threads_does() {
    use CoordinationStatus::{Blocked, Completed, Failed, Running, Waiting};
    for (workers, state, group) in [
        (&[Completed, Failed][..], StepState::Completed, Group::Ended),
        (&[Completed, Waiting], StepState::Waiting, Group::Running),
        (&[Waiting, Running], StepState::Working, Group::Running),
        (&[Running, Blocked], StepState::NeedsYou, Group::NeedsYou),
    ] {
        let names = ["one", "two"];
        let workers = names.iter().zip(workers);
        let workers: Vec<_> = workers.map(|(id, is)| (*id, "lead", *is)).collect();
        let graph = graph(&workers);
        let graph = Graph::of(&graph).unwrap();
        assert_eq!((graph.state(), graph.group()), (state, group));
    }
}

#[test]
fn what_is_asked_first_stands_first_whoever_asks() {
    let graph = testing::asking_graph(now());
    let graph = Graph::of(&graph).unwrap();
    let asks = graph.asks();
    let asks: Vec<_> = asks
        .iter()
        .map(|(thread, ask)| (thread.thread_id.as_str(), ask.id.as_str()))
        .collect();
    assert_eq!(asks, [("export-zones", "ask-1"), ("package", "ask-2")]);
    assert_eq!(graph.workers_at_work(), 2);
    let delegated = graph
        .threads()
        .filter(|thread| thread.origin == Some(CoordinationOrigin::Delegated));
    assert_eq!(delegated.count(), 1);
}

#[test]
fn a_worker_sits_right_of_the_thread_that_started_it() {
    use CoordinationStatus::{Completed, Running};
    let graph = graph(&[
        ("one", "lead", Running),
        ("two", "lead", Completed),
        ("below-one", "one", Completed),
        // Its starter is not here, so it goes with the coordinator's own.
        ("lost", "gone", Running),
    ]);
    let place = |id: &str, column, row| (id.to_owned(), column, row);
    assert_eq!(
        places(&graph),
        [
            place("lead", 0., 1.),
            place("one", 1., 0.),
            place("two", 1., 1.),
            place("below-one", 2., 0.),
            place("lost", 1., 2.),
        ]
    );
    let flow = Graph::of(&graph).unwrap().flow(&METRICS);
    let taken: Vec<_> = flow
        .edges
        .iter()
        .map(|edge| (flow.nodes[edge.to].step.thread_id.as_str(), edge.taken))
        .collect();
    let expected = [
        ("one", true),
        ("two", false),
        ("lost", true),
        ("below-one", false),
    ];
    assert_eq!(taken.len(), expected.len());
    assert!(
        expected.iter().all(|edge| taken.contains(edge)),
        "{taken:?}"
    );
}

#[test]
fn many_workers_stand_in_further_columns_and_one_more_moves_none_of_them() {
    let names: Vec<String> = (0..20).map(|at| format!("worker-{at}")).collect();
    let workers = |count: usize| {
        let workers = names[..count].iter();
        let workers: Vec<_> = workers
            .map(|name| (name.as_str(), "lead", CoordinationStatus::Running))
            .collect();
        places(&graph(&workers))
    };
    let columns = |places: &[(String, f32, f32)]| -> Vec<f32> {
        places.iter().map(|(_, column, _)| *column).collect()
    };
    let twenty = columns(&workers(20));
    assert_eq!(twenty[1..9], [1.; 8]);
    assert_eq!(twenty[9..17], [2.; 8]);
    assert_eq!(twenty[17..], [3.; 4]);
    for count in 1..20 {
        let fewer = workers(count);
        let more = workers(count + 1);
        assert_eq!(columns(&fewer), columns(&more)[..=count]);
        // Those in a full column stay where they are.
        let full = (count / 8) * 8;
        assert_eq!(fewer[1..=full], more[1..=full]);
        // None is on another, nor on the coordinator.
        let mut taken: Vec<String> = more
            .iter()
            .map(|(_, column, row)| format!("{column} {row}"))
            .collect();
        taken.sort();
        taken.dedup();
        assert_eq!(taken.len(), count + 2);
    }
}

#[test]
fn a_thread_has_worked_until_now_or_until_it_ended() {
    let minutes = |status| {
        let thread = coordination_thread("one", None, status, 30, now());
        let (since, until) = span(&thread, now()).unwrap();
        until.duration_since(since).as_mins()
    };
    assert_eq!(minutes(CoordinationStatus::Running), 30);
    assert_eq!(minutes(CoordinationStatus::Completed), 15);
}
