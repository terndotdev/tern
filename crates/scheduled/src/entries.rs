//! What the Workflows page lists: a server's workflow runs, and the
//! coordinators whose agents started other threads, under the projects they work
//! in.

use tern_protocol::ids::{ProjectId, ThreadId, WorkflowRunId};
use tern_protocol::shell::ThreadShell;

use crate::coordination::{Coordination, Graph};
use crate::workflows::sidebar::{self, SidebarRun};
use crate::workflows::state::Workflows;
use crate::workflows::{Filter, Group};

/// Names an [`Entry`].
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum EntryId {
    Run(WorkflowRunId),
    /// By its coordinator.
    Graph(ThreadId),
}

/// One row of the list.
#[derive(Debug, Clone, PartialEq)]
pub enum Entry<'a> {
    Run(SidebarRun<'a>),
    Graph(Graph<'a>),
}

impl Entry<'_> {
    pub fn id(&self) -> EntryId {
        match self {
            Self::Run(run) => EntryId::Run(run.id().clone()),
            Self::Graph(graph) => EntryId::Graph(graph.id().clone()),
        }
    }

    pub fn group(&self) -> Group {
        match self {
            Self::Run(run) => run.group(),
            Self::Graph(graph) => graph.group(),
        }
    }

    /// The project it works in. A run that GitHub started is about an issue or a
    /// pull request, and the threads of its steps say it, once there are some.
    pub fn project(&self) -> Option<ProjectId> {
        match self {
            Self::Run(run) => {
                let subject = run.listed.run.subject.as_ref();
                let subject = subject.filter(|subject| subject.kind == "project");
                let project = subject.map(|subject| ProjectId(subject.key.clone()));
                let of_step = || Some(run.threads.first()?.thread.project_id.clone());
                project.or_else(of_step)
            }
            Self::Graph(graph) => Some(graph.coordinator.project_id.clone()),
        }
    }

    /// What it goes by in its group: when it was pinned, which no coordinator
    /// is here, and when it last changed.
    fn place(&self) -> (Option<&str>, &str) {
        match self {
            Self::Run(run) => {
                let run = run.listed.run;
                (run.pinned_at.as_deref(), &run.updated_at)
            }
            Self::Graph(graph) => (None, graph.changed_at()),
        }
    }
}

/// What there is to list, in the thread list's shape.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Listing<'a> {
    /// What goes on, under the projects of the thread list and in their order.
    pub projects: Vec<Project<'a>>,
    /// What ended, the pinned runs first, then the last to change.
    pub ended: Vec<Entry<'a>>,
}

/// What goes on in a project: what needs a person, then what is under way, in
/// each the pinned runs first, then the last to change.
#[derive(Debug, Clone, PartialEq)]
pub struct Project<'a> {
    /// Which of the thread list's it is. `None` for what is in none of them.
    pub place: Option<usize>,
    pub entries: Vec<Entry<'a>>,
}

/// Whether there is nothing to list.
pub fn is_empty(workflows: &Workflows, coordination: Option<&Coordination>) -> bool {
    let mut graphs = coordination.into_iter().flat_map(Coordination::graphs);
    workflows.list(Filter::All).is_empty() && graphs.next().is_none()
}

/// The runs, with the threads of their steps among `threads`, all of the
/// server's, and the coordinators, of all these the ones that `matches`.
/// `place` says where the thread list has a project.
///
/// A run counts as one that needs a person also while an agent in one of its
/// threads asks for something.
pub fn listing<'a>(
    workflows: &'a Workflows,
    coordination: Option<&'a Coordination>,
    threads: &'a [ThreadShell],
    matches: impl Fn(&Entry<'a>) -> bool,
    place: impl Fn(&ProjectId) -> Option<usize>,
) -> Listing<'a> {
    let graphs = coordination.into_iter().flat_map(Coordination::graphs);
    let runs = sidebar::with_threads(workflows, threads).map(Entry::Run);
    let entries = runs.chain(graphs.map(Entry::Graph));
    let mut entries: Vec<Entry<'a>> = entries.filter(matches).collect();
    // The server writes every time the same way, so they sort as text.
    entries.sort_by(|one, other| {
        let groups = one.group().cmp(&other.group());
        groups.then_with(|| other.place().cmp(&one.place()))
    });
    let mut listing = Listing::default();
    for entry in entries {
        if entry.group() == Group::Ended {
            listing.ended.push(entry);
            continue;
        }
        let place = entry.project().and_then(|project| place(&project));
        let mut projects = listing.projects.iter_mut();
        match projects.find(|project| project.place == place) {
            Some(project) => project.entries.push(entry),
            None => listing.projects.push(Project {
                place,
                entries: vec![entry],
            }),
        }
    }
    // What is in none of them comes last.
    let in_order = |project: &Project| project.place.unwrap_or(usize::MAX);
    listing.projects.sort_by_key(in_order);
    listing
}

#[cfg(test)]
mod tests;
