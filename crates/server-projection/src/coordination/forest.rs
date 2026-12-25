//! The trees the threads make: which are workers of which, and what of them a graph holds.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet};

use tern_protocol::coordination::{
    CoordinationGraph, CoordinationOrigin, CoordinationStatus, CoordinationThread, FINISHED_WORKERS,
};
use tern_protocol::ids::ThreadId;

/// How a thread came to be.
#[derive(Debug, Clone, PartialEq)]
pub struct Start {
    pub thread: ThreadId,
    pub origin: Origin,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Origin {
    /// No agent started it, or none whose thread the server knows.
    Person,
    /// An agent started it and has not sent its first message, which says whose it is.
    NotSaid,
    Agent(ThreadId, CoordinationOrigin),
}

/// A thread of a graph, before it has its place in one.
#[derive(Debug, Clone, PartialEq)]
pub struct Member {
    /// Without who started it.
    pub thread: CoordinationThread,
    pub settled: bool,
    /// An agent step of a workflow run, which the run shows.
    pub workflow_step: bool,
}

/// Whether there is something left for the thread to do.
fn is_live(status: CoordinationStatus) -> bool {
    matches!(
        status,
        CoordinationStatus::Running | CoordinationStatus::Waiting | CoordinationStatus::Blocked
    )
}

/// The threads agents started, with those that started them.
#[derive(Debug, Default)]
pub struct Forest {
    /// Who started each worker. It never changes, and is kept for a worker that was archived or
    /// deleted, so the ones it started still find the threads before it.
    starts: HashMap<ThreadId, (ThreadId, CoordinationOrigin)>,
    /// The threads no agent started.
    others: HashSet<ThreadId>,
    /// The threads that started one.
    starters: HashSet<ThreadId>,
    /// The workers and starters that are neither archived nor deleted.
    members: HashMap<ThreadId, Member>,
}

impl Forest {
    /// Whether who started `thread` has yet to be read.
    pub fn is_unknown(&self, thread: &ThreadId) -> bool {
        !self.starts.contains_key(thread) && !self.others.contains(thread)
    }

    /// Whether `thread` is in a graph, or was before it was archived.
    pub fn takes_part(&self, thread: &ThreadId) -> bool {
        self.starts.contains_key(thread) || self.starters.contains(thread)
    }

    /// Keeps how threads came to be. The threads that take part since: the workers among them, and
    /// the ones that started those.
    pub fn learn(&mut self, starts: Vec<Start>) -> HashSet<ThreadId> {
        let mut new = HashSet::new();
        for Start { thread, origin } in starts {
            match origin {
                Origin::NotSaid => {}
                Origin::Agent(by, how) if by != thread => {
                    if self.starters.insert(by.clone()) {
                        new.insert(by.clone());
                    }
                    self.starts.insert(thread.clone(), (by, how));
                    new.insert(thread);
                }
                Origin::Agent(..) | Origin::Person => {
                    self.others.insert(thread);
                }
            }
        }
        new
    }

    /// Takes `member` as what `thread` is now, `None` for one that is archived or deleted. Whether
    /// that changed anything.
    pub fn put(&mut self, thread: ThreadId, member: Option<Member>) -> bool {
        match member {
            Some(member) if self.members.get(&thread) == Some(&member) => false,
            Some(member) => {
                self.members.insert(thread, member);
                true
            }
            None => self.members.remove(&thread).is_some(),
        }
    }

    /// The thread that started `thread`, or the nearest before it that is still there.
    fn above(&self, thread: &ThreadId) -> Option<&ThreadId> {
        let mut passed = HashSet::new();
        let mut by = &self.starts.get(thread)?.0;
        while !self.members.contains_key(by) {
            // Threads never start each other in a circle, unless their rows are wrong.
            if !passed.insert(by) {
                return None;
            }
            by = &self.starts.get(by)?.0;
        }
        Some(by)
    }

    /// Every graph there is something to see in: its coordinator is not settled, or a thread in it
    /// has something left to do. The one that started last comes first.
    pub fn graphs(&self) -> Vec<CoordinationGraph> {
        let mut below: HashMap<&ThreadId, Vec<&ThreadId>> = HashMap::new();
        let mut coordinators = Vec::new();
        for id in self.members.keys() {
            match self.above(id) {
                Some(by) => below.entry(by).or_default().push(id),
                None => coordinators.push(id),
            }
        }
        coordinators.sort_by_key(|id| Reverse((&self.members[*id].thread.created_at, *id)));
        coordinators
            .into_iter()
            .filter(|id| below.contains_key(id))
            .filter_map(|id| self.graph(id, &below))
            .collect()
    }

    fn graph(
        &self,
        coordinator: &ThreadId,
        below: &HashMap<&ThreadId, Vec<&ThreadId>>,
    ) -> Option<CoordinationGraph> {
        let root = &self.members[coordinator];
        // The first started first, but never before the one that started it.
        let mut threads: Vec<(&Member, Option<&ThreadId>)> = Vec::new();
        let mut open = BinaryHeap::from([Reverse((
            root.thread.created_at.as_str(),
            coordinator,
            None::<&ThreadId>,
        ))]);
        while let Some(Reverse((_, id, by))) = open.pop() {
            threads.push((&self.members[id], by));
            open.extend(below.get(id).into_iter().flatten().map(|worker| {
                let created_at = self.members[*worker].thread.created_at.as_str();
                Reverse((created_at, *worker, Some(id)))
            }));
        }
        let live = |member: &Member| is_live(member.thread.status);
        if root.workflow_step || root.settled && !threads.iter().any(|(member, _)| live(member)) {
            return None;
        }

        let mut finished: Vec<&CoordinationThread> = threads
            .iter()
            .skip(1)
            .filter(|(member, _)| !live(member))
            .map(|(member, _)| &member.thread)
            .collect();
        finished.sort_by_key(|thread| Reverse(&thread.created_at));
        let left_out = finished.iter().skip(FINISHED_WORKERS);
        let mut left_out: HashSet<&ThreadId> = left_out.map(|thread| &thread.thread_id).collect();
        // Those that started one that stays, stay. A worker comes after its starter, so backwards
        // each has had all below it looked at.
        for (member, by) in threads.iter().rev() {
            if let Some(by) = by
                && !left_out.contains(&member.thread.thread_id)
            {
                left_out.remove(by);
            }
        }

        let shown = threads
            .iter()
            .filter(|(member, _)| !left_out.contains(&member.thread.thread_id));
        let shown = shown.map(|(member, by)| CoordinationThread {
            started_by: by.cloned(),
            origin: by.and(
                self.starts
                    .get(&member.thread.thread_id)
                    .map(|start| start.1),
            ),
            ..member.thread.clone()
        });
        Some(CoordinationGraph {
            coordinator_id: coordinator.clone(),
            threads: shown.collect(),
            older: u32::try_from(left_out.len()).unwrap_or(u32::MAX),
        })
    }
}

#[cfg(test)]
mod tests;
