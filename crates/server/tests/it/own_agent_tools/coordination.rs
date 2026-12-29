//! `tern.coordination.subscribe`: a client follows the threads agents work through while they come,
//! ask, finish and fail.

use std::collections::HashMap;

use tern_protocol::coordination::{
    CoordinationGraph, CoordinationItem, CoordinationOrigin, CoordinationStatus,
    CoordinationThread, CoordinationWait, SUBSCRIBE,
};
use tern_protocol::ids::ThreadId;
use tokio::sync::mpsc::UnboundedReceiver;

use super::batch_creation::{Fixture, PARENT, PROJECT};
use super::delegated_wait::{delegate, turn};
use super::interrupt::wait_run;
use super::*;

const STREAM: u64 = 90;

/// A client that keeps the graphs as the stream says.
pub(super) struct Follower {
    socket: Socket,
    sequence: u64,
    graphs: HashMap<ThreadId, CoordinationGraph>,
}

impl Follower {
    /// Subscribes, and takes the snapshot the stream starts with.
    pub(super) async fn open(address: &str) -> TestResult<Self> {
        let mut follower = Self {
            socket: open(address).await?,
            sequence: 0,
            graphs: HashMap::new(),
        };
        start_stream(&mut follower.socket, STREAM, SUBSCRIBE, &json!({})).await?;
        let first = follower.next().await?;
        assert!(
            matches!(first[..], [CoordinationItem::Snapshot { .. }]),
            "{first:?}"
        );
        follower.take(first)?;
        Ok(follower)
    }

    async fn next(&mut self) -> TestResult<Vec<CoordinationItem>> {
        let mut streamed = Streamed::default();
        let wait = Duration::from_secs(15);
        let some = |items: &[Value]| !items.is_empty();
        collect(&mut self.socket, STREAM, &mut streamed, some, wait).await?;
        assert!(streamed.exit.is_none(), "{:?}", streamed.exit);
        if streamed.items.is_empty() {
            return Err(format!("nothing more came after {:#?}", self.graphs).into());
        }
        Ok(streamed
            .items
            .into_iter()
            .map(serde_json::from_value)
            .collect::<Result<_, _>>()?)
    }

    fn take(&mut self, items: Vec<CoordinationItem>) -> TestResult {
        for item in items {
            let read_at = match item {
                CoordinationItem::Snapshot { sequence, graphs } => {
                    let graphs = graphs.into_iter();
                    self.graphs = graphs
                        .map(|graph| (graph.coordinator_id.clone(), graph))
                        .collect();
                    sequence
                }
                CoordinationItem::GraphUpdated { sequence, graph } => {
                    let sent = self
                        .graphs
                        .insert(graph.coordinator_id.clone(), (*graph).clone());
                    assert_ne!(sent.as_ref(), Some(&*graph), "only what changed is sent");
                    sequence
                }
                CoordinationItem::GraphRemoved {
                    sequence,
                    coordinator_id,
                } => {
                    let sent = self.graphs.remove(&coordinator_id);
                    assert!(sent.is_some(), "{coordinator_id:?} was not there");
                    sequence
                }
                CoordinationItem::Unknown => return Err("an item tern does not know".into()),
            };
            assert!(read_at >= self.sequence, "an event is not read twice");
            self.sequence = read_at;
        }
        Ok(())
    }

    fn graph(&self, coordinator: &str) -> Option<&CoordinationGraph> {
        self.graphs.get(&ThreadId(coordinator.to_owned()))
    }

    /// The graph of `coordinator` once `done` holds for it.
    pub(super) async fn until(
        &mut self,
        coordinator: &str,
        done: impl Fn(&CoordinationGraph) -> bool,
    ) -> TestResult<CoordinationGraph> {
        loop {
            if let Some(graph) = self.graph(coordinator).filter(|graph| done(graph)) {
                return Ok(graph.clone());
            }
            let items = self.next().await?;
            self.take(items)?;
        }
    }
}

/// `thread` as `graph` has it.
fn of<'a>(graph: &'a CoordinationGraph, thread: &str) -> Option<&'a CoordinationThread> {
    let mut threads = graph.threads.iter();
    threads.find(|there| there.thread_id.as_str() == thread)
}

fn is(graph: &CoordinationGraph, thread: &str, status: CoordinationStatus) -> bool {
    of(graph, thread).is_some_and(|thread| thread.status == status)
}

/// Whether `thread` is blocked on a question and `graph` says what it asks. The server stores the
/// request and the question's text apart, so a graph can come between the two, without the text.
fn asked(graph: &CoordinationGraph, thread: &str) -> bool {
    is(graph, thread, CoordinationStatus::Blocked)
        && of(graph, thread).is_some_and(|thread| thread.asks.iter().any(|ask| ask.text.is_some()))
}

/// A thread the agent of `fixture` launches, and its first turn.
async fn launch(
    fixture: &Fixture,
    turns: &mut UnboundedReceiver<fake_provider::Turn>,
    title: &str,
) -> TestResult<(String, fake_provider::Turn)> {
    let input = json!({"title": title, "message": format!("Work on {title}")});
    let reply = fixture.invoke("tern_thread_launch", input).await;
    let id = success(&reply)["threadId"]
        .as_str()
        .ok_or("a launch without a thread")?
        .to_owned();
    let turn = turn(turns, &id).await?;
    wait_run(&fixture.own, &id, 1, "running").await?;
    Ok((id, turn))
}

#[tokio::test(flavor = "multi_thread")]
async fn workers_come_ask_finish_and_fail_while_a_client_follows() -> TestResult {
    let (mut fixture, mut turns) = Fixture::open_controlled().await?;
    let mut follower = Follower::open(&fixture.address).await?;
    assert_eq!(follower.graphs, HashMap::new());
    fixture.start().await?;
    fixture.bind_caller()?;
    let lead = turn(&mut turns, PARENT).await?;

    // The first worker makes the graph, and each one after it joins it.
    let (one, first) = launch(&fixture, &mut turns, "one").await?;
    let graph = follower
        .until(PARENT, |graph| is(graph, &one, CoordinationStatus::Running))
        .await?;
    let ids = |graph: &CoordinationGraph| -> Vec<String> {
        let threads = graph.threads.iter();
        threads.map(|thread| thread.thread_id.0.clone()).collect()
    };
    assert_eq!(ids(&graph), [PARENT, &one]);
    let coordinator = &graph.threads[0];
    assert_eq!(coordinator.status, CoordinationStatus::Running);
    assert_eq!(coordinator.branch.as_deref(), Some("fixture-branch"));
    assert!(coordinator.worktree_path.is_some() && coordinator.origin.is_none());
    let worker = &graph.threads[1];
    assert_eq!(worker.title, "one");
    assert_eq!(worker.project_id.as_str(), PROJECT);
    assert_eq!(worker.started_by.as_ref(), Some(&coordinator.thread_id));
    assert_eq!(worker.origin, Some(CoordinationOrigin::Launched));
    let (two, second) = launch(&fixture, &mut turns, "two").await?;
    let running = wait_run(&fixture.own, PARENT, 1, "running").await?;
    let child = delegate(&fixture.own, &running, "child").await?;
    let task = turn(&mut turns, &child).await?;
    let graph = follower
        .until(PARENT, |graph| {
            is(graph, &child, CoordinationStatus::Running)
        })
        .await?;
    assert_eq!(ids(&graph), [PARENT, &one, &two, &child]);
    assert_eq!(graph.threads[3].origin, Some(CoordinationOrigin::Delegated));

    // A question of one worker is there until someone answers it.
    second
        .ask("which", "Which way?", &["Left", "Right"])
        .await?;
    let graph = follower.until(PARENT, |graph| asked(graph, &two)).await?;
    let ask = &of(&graph, &two).ok_or("two is gone")?.asks[..];
    assert_eq!(ask.len(), 1);
    assert_eq!(ask[0].text.as_deref(), Some("Which way?"));
    assert_eq!(ask[0].choices, ["Left", "Right"]);
    second.finish("completed").await?;
    wait_run(&fixture.own, &two, 1, "completed").await?;
    let answer = json!({
        "type": "runtime-request.respond", "commandId": "answer", "threadId": two,
        "requestId": ask[0].id.0, "answers": {"question-1": "Left"},
    });
    dispatch(&mut fixture.socket, answer).await?;
    let second = turn(&mut turns, &two).await?;
    let graph = follower
        .until(PARENT, |graph| is(graph, &two, CoordinationStatus::Running))
        .await?;
    assert_eq!(of(&graph, &two).ok_or("two is gone")?.asks, []);

    // One completes and one fails, which says why.
    first.answer("Done.").await?;
    let failure =
        json!({"class": "provider_error", "message": "The model went away", "code": null});
    second.fail(failure).await?;
    let graph = follower
        .until(PARENT, |graph| {
            is(graph, &one, CoordinationStatus::Completed)
                && is(graph, &two, CoordinationStatus::Failed)
        })
        .await?;
    let failed = of(&graph, &two).ok_or("two is gone")?;
    assert!(failed.ended_at.is_some());
    assert_eq!(failed.error.as_deref(), Some("The model went away"));

    // The coordinator that ended its turn waits for the task that will wake it.
    lead.finish("completed").await?;
    let graph = follower
        .until(PARENT, |graph| {
            is(graph, PARENT, CoordinationStatus::Waiting)
        })
        .await?;
    assert_eq!(graph.threads[0].waits_on, Some(CoordinationWait::Threads));
    task.answer("Checked.").await?;
    let lead = turn(&mut turns, PARENT).await?;
    follower
        .until(PARENT, |graph| {
            is(graph, &child, CoordinationStatus::Completed)
                && is(graph, PARENT, CoordinationStatus::Running)
        })
        .await?;
    lead.finish("completed").await?;
    follower
        .until(PARENT, |graph| {
            is(graph, PARENT, CoordinationStatus::Completed)
        })
        .await?;

    // An archived worker leaves its graph, and the graph goes with its last one.
    for (at, worker) in [&one, &two, &child].into_iter().enumerate() {
        let archive = json!({
            "type": "thread.archive", "commandId": format!("archive-{at}"), "threadId": worker,
        });
        dispatch(&mut fixture.socket, archive).await?;
        while follower
            .graph(PARENT)
            .is_some_and(|graph| of(graph, worker).is_some())
        {
            let items = follower.next().await?;
            follower.take(items)?;
        }
    }
    assert_eq!(follower.graphs, HashMap::new());
    Ok(())
}

/// The graphs are read from the threads, so a server that starts again has them, and a client goes
/// on following the worker the restart cut short.
#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_starts_again_has_the_same_graph() -> TestResult {
    let (mut fixture, mut turns) = Fixture::open_controlled().await?;
    fixture.start().await?;
    fixture.bind_caller()?;
    let lead = turn(&mut turns, PARENT).await?;
    let (done, first) = launch(&fixture, &mut turns, "done").await?;
    let (cut, _still) = launch(&fixture, &mut turns, "cut").await?;
    let (asks, asking) = launch(&fixture, &mut turns, "asks").await?;
    first.answer("Done.").await?;
    asking
        .ask("which", "Which way?", &["Left", "Right"])
        .await?;
    asking.finish("completed").await?;
    // The graph says nothing of this end while the question is open, and without it in the copy
    // the restart would run the turn again.
    wait_run(&fixture.own, &asks, 1, "completed").await?;
    lead.finish("completed").await?;
    let mut follower = Follower::open(&fixture.address).await?;
    let before = follower
        .until(PARENT, |graph| {
            is(graph, PARENT, CoordinationStatus::Completed)
                && is(graph, &done, CoordinationStatus::Completed)
                && is(graph, &cut, CoordinationStatus::Running)
                && asked(graph, &asks)
        })
        .await?;

    // A copy, as the one that stopped had it on disk.
    let restored = tempfile::tempdir()?;
    let data = restored.path().join("userdata");
    std::fs::create_dir(&data)?;
    let path = fixture.own.db.path();
    let copy = data.join(path.file_name().ok_or("a database without a name")?);
    let read_only = rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY;
    rusqlite::Connection::open_with_flags(path, read_only)?
        .execute("VACUUM INTO ?1", [copy.to_str().ok_or("not a path")?])?;
    let (again, address) = start_own_with(restored.path(), scratch_tools(restored.path())).await?;
    let mut turns = fake_provider::controlled(&again);
    let mut follower = Follower::open(&address).await?;
    assert_eq!(follower.graph(PARENT), Some(&before));

    again
        .recover(tern_server::own::turns::recovery::Trigger::Startup)
        .await;
    turn(&mut turns, &cut)
        .await?
        .answer("Done after all.")
        .await?;
    let after = follower
        .until(PARENT, |graph| {
            is(graph, &cut, CoordinationStatus::Completed)
        })
        .await?;
    assert_eq!(after.threads.len(), before.threads.len());
    for thread in [PARENT, &done, &asks] {
        assert_eq!(of(&after, thread), of(&before, thread));
    }
    Ok(())
}
