//! The threads agents started, as the app keeps them for each server it
//! follows: each coordinator, which is a thread whose agent started others,
//! with these as its workers. The Workflows page lists them among the runs
//! ([`crate::entries`]) and draws one as a run's steps are drawn.
//!
//! - [`Coordination`] is what one server said. The app keeps one beside each
//!   server's backend, tells it how the connection stands and what the server
//!   sent, and never asks for it by itself: workers come, change and go as the
//!   server says ([`tern_protocol::coordination`]).
//! - [`Graph`] reads one of its graphs, whose shape follows from its threads
//!   alone, however many there are.
//! - How far a thread is goes by the words and looks of a run's step
//!   ([`StepState`]).

use std::collections::HashMap;

use jiff::Timestamp;
use tern_core::RpcError;
use tern_core::server_events::ConnectionStatus;
pub use tern_core::server_events::CoordinationEvent;
use tern_protocol::coordination::{
    CoordinationAsk, CoordinationGraph, CoordinationItem, CoordinationStatus, CoordinationThread,
    CoordinationWait,
};
use tern_protocol::ids::ThreadId;
use tern_protocol::server::ServerConfig;

use crate::workflows::layout::{Flow, Metrics};
use crate::workflows::server::Request;
use crate::workflows::state::Standing;
use crate::workflows::steps::StepState;
use crate::workflows::{Failure, Group};

/// One server's coordinators with their workers.
#[derive(Debug, Clone, Default)]
pub struct Coordination {
    standing: Standing,
    /// The environment all of this is from.
    environment: Option<String>,
    /// What it said last, none of them without threads. `None` before it said.
    graphs: Option<Vec<CoordinationGraph>>,
    /// The coordinator whose graph is on screen.
    open: Option<ThreadId>,
}

impl Coordination {
    /// Takes in how the connection to the server is. What it brought stays.
    pub fn status(&mut self, status: &ConnectionStatus) {
        self.standing.follow(status);
    }

    /// Takes in what the server is and can do, as it says on each connection.
    pub fn config(&mut self, config: &ServerConfig) {
        let environment = config.environment.as_ref();
        let environment = environment.map(|environment| &environment.environment_id);
        let supported = config.supports_coordination();
        if self.environment.as_ref() != environment || !supported {
            self.graphs = None;
            self.open = None;
        }
        self.environment = environment.cloned();
        if !supported {
            self.standing = Standing::Unsupported;
        }
    }

    /// Takes in what the server sent.
    pub fn receive(&mut self, event: CoordinationEvent) {
        match event {
            CoordinationEvent::Item(CoordinationItem::Snapshot { mut graphs, .. }) => {
                graphs.retain(|graph| !graph.threads.is_empty());
                self.graphs = Some(graphs);
                self.standing = Standing::Loaded;
            }
            CoordinationEvent::Item(CoordinationItem::GraphUpdated { graph, .. }) => {
                let graphs = self.graphs.get_or_insert_default();
                let mut held = graphs.iter_mut();
                match held.find(|held| held.coordinator_id == graph.coordinator_id) {
                    Some(held) if !graph.threads.is_empty() => *held = *graph,
                    None if !graph.threads.is_empty() => graphs.push(*graph),
                    _ => self.remove(&graph.coordinator_id),
                }
            }
            CoordinationEvent::Item(CoordinationItem::GraphRemoved { coordinator_id, .. }) => {
                self.remove(&coordinator_id);
            }
            CoordinationEvent::Item(CoordinationItem::Unknown) => {}
            CoordinationEvent::Failed(error) => {
                self.standing = Standing::Failed(unread(&error));
            }
        }
        if self.standing == Standing::Loaded && self.open_graph().is_none() {
            self.open = None;
        }
    }

    fn remove(&mut self, coordinator: &ThreadId) {
        if let Some(graphs) = &mut self.graphs {
            graphs.retain(|graph| graph.coordinator_id != *coordinator);
        }
    }

    pub fn standing(&self) -> &Standing {
        &self.standing
    }

    /// Whether the server is yet to say which there are, for the first time.
    pub fn is_on_its_way(&self) -> bool {
        self.standing == Standing::Loading && self.graphs.is_none()
    }

    /// Whether what there is may have changed since.
    pub fn is_stale(&self) -> bool {
        self.standing != Standing::Loaded
    }

    pub fn graphs(&self) -> impl Iterator<Item = Graph<'_>> {
        self.graphs.iter().flatten().filter_map(Graph::of)
    }

    /// Every thread that is in a graph, once the server said which there are.
    pub fn threads(&self) -> Option<impl Iterator<Item = &CoordinationThread>> {
        let graphs = self.graphs.as_ref()?.iter();
        Some(graphs.flat_map(|graph| &graph.threads))
    }

    /// Puts the graph of `coordinator` on screen, or none.
    pub fn open(&mut self, coordinator: Option<ThreadId>) {
        self.open = coordinator;
    }

    /// The graph on screen, if one is.
    pub fn open_graph(&self) -> Option<Graph<'_>> {
        let open = self.open.as_ref()?;
        self.graphs().find(|graph| graph.id() == open)
    }
}

/// Why the server does not say, in its own words where it has some.
fn unread(error: &RpcError) -> Failure {
    let said = match error {
        RpcError::Failed(refusal) => refusal["message"].as_str(),
        _ => None,
    };
    match said.filter(|said| !said.trim().is_empty()) {
        Some(said) => Failure::Failed(said.to_owned()),
        None => Failure::said(error),
    }
}

/// Asks for the threads again, after the server failed to send them.
pub fn reload(coordination: &mut Coordination) -> Option<Request> {
    let failed = matches!(coordination.standing, Standing::Failed(_));
    if failed {
        coordination.standing = Standing::Loading;
    }
    failed.then_some(Request::FollowCoordination)
}

/// A coordinator with its workers.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Graph<'a> {
    pub coordinator: &'a CoordinationThread,
    /// Each after the one that started it, in the order they were started.
    pub workers: &'a [CoordinationThread],
    /// How many more have nothing left to do and are not among them.
    pub older: u32,
}

impl<'a> Graph<'a> {
    fn of(graph: &'a CoordinationGraph) -> Option<Self> {
        let (coordinator, workers) = graph.threads.split_first()?;
        Some(Self {
            coordinator,
            workers,
            older: graph.older,
        })
    }

    pub fn id(&self) -> &'a ThreadId {
        &self.coordinator.thread_id
    }

    /// The coordinator, then its workers.
    pub fn threads(&self) -> impl Iterator<Item = &'a CoordinationThread> + use<'a> {
        std::iter::once(self.coordinator).chain(self.workers)
    }

    /// How many workers there ever were, but for the archived ones.
    pub fn worker_count(&self) -> usize {
        self.workers.len() + usize::try_from(self.older).unwrap_or(usize::MAX)
    }

    /// How many workers work now.
    pub fn workers_at_work(&self) -> usize {
        let at_work = |worker: &&CoordinationThread| state(worker) == StepState::Working;
        self.workers.iter().filter(at_work).count()
    }

    /// What its threads ask of the user, the first asked first.
    pub fn asks(&self) -> Vec<(&'a CoordinationThread, &'a CoordinationAsk)> {
        let threads = self.threads();
        let mut asks: Vec<_> = threads
            .flat_map(|thread| thread.asks.iter().map(move |ask| (thread, ask)))
            .collect();
        // The server writes every time the same way, so they sort as text.
        asks.sort_by(|(_, one), (_, other)| one.asked_at.cmp(&other.asked_at));
        asks
    }

    /// How far all of it is: what one of its threads needs or does, else how
    /// the coordinator's own work ended.
    pub fn state(&self) -> StepState {
        let any = |is: StepState| self.threads().any(|thread| state(thread) == is);
        let live = [
            StepState::NeedsYou,
            StepState::Working,
            StepState::Waiting,
            StepState::Queued,
        ];
        live.into_iter()
            .find(|state| any(*state))
            .unwrap_or_else(|| state(self.coordinator))
    }

    pub fn group(&self) -> Group {
        match self.state() {
            StepState::NeedsYou => Group::NeedsYou,
            StepState::Working | StepState::Waiting | StepState::Queued => Group::Running,
            _ => Group::Ended,
        }
    }

    /// When a thread in it was made, went to work or ended last.
    pub fn changed_at(&self) -> &'a str {
        let times = self.threads().flat_map(|thread| {
            let times = [&thread.started_at, &thread.ended_at].into_iter().flatten();
            let asked = thread.asks.iter().map(|ask| &ask.asked_at);
            times.chain([&thread.created_at]).chain(asked)
        });
        times.max().map_or("", String::as_str)
    }

    /// Its threads as a flow, each right of the one that started it. The ways
    /// to those that go on are the ones taken.
    pub fn flow(&self, metrics: &Metrics) -> Flow<'static, &'a CoordinationThread> {
        let threads: Vec<_> = self.threads().collect();
        let ids = threads.iter().enumerate();
        let places: HashMap<&ThreadId, usize> =
            ids.map(|(at, thread)| (&thread.thread_id, at)).collect();
        let above: Vec<Option<usize>> = threads
            .iter()
            .enumerate()
            .map(|(at, thread)| {
                let by = thread.started_by.as_ref();
                let by = by.and_then(|by| places.get(by)).copied();
                // One whose starter is not here goes below the coordinator.
                let by = by.filter(|by| *by < at).unwrap_or(0);
                (at > 0).then_some(by)
            })
            .collect();
        let mut flow = Flow::tree(threads, &above, metrics);
        for edge in &mut flow.edges {
            edge.taken = goes_on(flow.nodes[edge.to].step);
        }
        flow
    }
}

/// How far `thread` is, as a run's step.
pub fn state(thread: &CoordinationThread) -> StepState {
    match thread.status {
        CoordinationStatus::Blocked => StepState::NeedsYou,
        _ if !thread.asks.is_empty() => StepState::NeedsYou,
        CoordinationStatus::Idle => StepState::Pending,
        CoordinationStatus::Running => StepState::Working,
        CoordinationStatus::Waiting if thread.waits_on == Some(CoordinationWait::Queue) => {
            StepState::Queued
        }
        CoordinationStatus::Waiting => StepState::Waiting,
        CoordinationStatus::Completed => StepState::Completed,
        CoordinationStatus::Failed => StepState::Failed,
        CoordinationStatus::Stopped => StepState::Ended,
        CoordinationStatus::Unknown => StepState::Unknown,
    }
}

/// Whether `thread` has something left to do.
pub fn goes_on(thread: &CoordinationThread) -> bool {
    matches!(
        state(thread),
        StepState::NeedsYou | StepState::Working | StepState::Waiting | StepState::Queued
    )
}

/// From when to when `thread` worked last, `now` while it still does.
pub fn span(thread: &CoordinationThread, now: Timestamp) -> Option<(Timestamp, Timestamp)> {
    let read = |at: &Option<String>| at.as_ref()?.parse::<Timestamp>().ok();
    let since = read(&thread.started_at)?;
    let until = match goes_on(thread) {
        true => now,
        false => read(&thread.ended_at)?,
    };
    Some((since, until.max(since)))
}

#[cfg(test)]
mod tests;
