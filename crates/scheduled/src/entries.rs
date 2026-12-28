//! What the Workflows page lists: a server's workflow runs, and the
//! coordinators whose agents started other threads, under the same filters.

use tern_protocol::ids::{ThreadId, WorkflowRunId};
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

    fn group(&self) -> Group {
        match self {
            Self::Run(run) => run.group(),
            Self::Graph(graph) => graph.group(),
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

/// Whether there is nothing to list, whatever the filter.
pub fn is_empty(workflows: &Workflows, coordination: Option<&Coordination>) -> bool {
    let mut graphs = coordination.into_iter().flat_map(Coordination::graphs);
    workflows.list(Filter::All).is_empty() && graphs.next().is_none()
}

/// What `filter` shows: what needs a person, what is under way, then what
/// ended, in each the pinned runs first, then the last to change.
///
/// The runs have the threads of their steps among `threads`, all of the
/// server's, where these are listed under them. A run counts as one that needs a
/// person also while an agent in one of them asks for something. Without any
/// `threads` it goes by what the run itself says.
pub fn list<'a>(
    workflows: &'a Workflows,
    coordination: Option<&'a Coordination>,
    threads: &'a [ThreadShell],
    filter: Filter,
) -> Vec<Entry<'a>> {
    let graphs = coordination.into_iter().flat_map(Coordination::graphs);
    let runs = sidebar::with_threads(workflows, threads).map(Entry::Run);
    let entries = runs.chain(graphs.map(Entry::Graph));
    let mut entries: Vec<Entry<'a>> = entries
        .filter(|entry| filter.shows(entry.group()))
        .collect();
    // The server writes every time the same way, so they sort as text.
    entries.sort_by(|one, other| {
        let groups = one.group().cmp(&other.group());
        groups.then_with(|| other.place().cmp(&one.place()))
    });
    entries
}

/// The filter the list of `threads`' runs opens with, as upstream's: what needs
/// a person, else what is under way, else everything. With one of them open, the
/// first of those that shows it.
pub fn opening_filter(
    workflows: &Workflows,
    coordination: Option<&Coordination>,
    threads: &[ThreadShell],
) -> Filter {
    let graph = || coordination.and_then(Coordination::open_graph);
    // Nothing is known of a run that is not among those the server sent.
    let open = match workflows.open_run() {
        Some(open) => {
            let run = sidebar::run(workflows, open.id(), threads);
            Some(run.map(|run| run.group()))
        }
        None => graph().map(|graph| Some(graph.group())),
    };
    let opening = |filter: &Filter| match open {
        Some(group) => group.is_some_and(|group| filter.shows(group)),
        None => !list(workflows, coordination, threads, *filter).is_empty(),
    };
    [Filter::NeedsYou, Filter::Running]
        .into_iter()
        .find(opening)
        .unwrap_or(Filter::All)
}

#[cfg(test)]
mod tests;
