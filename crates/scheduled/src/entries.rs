//! What the Workflows page lists: a server's workflow runs, and the
//! coordinators whose agents started other threads, under the same filters.

use tern_protocol::ids::{ThreadId, WorkflowRunId};

use crate::coordination::{Coordination, Graph};
use crate::workflows::state::Workflows;
use crate::workflows::{Filter, Group, Listed};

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
    Run(Listed<'a>),
    Graph(Graph<'a>),
}

impl Entry<'_> {
    pub fn id(&self) -> EntryId {
        match self {
            Self::Run(listed) => EntryId::Run(listed.run.run_id.clone()),
            Self::Graph(graph) => EntryId::Graph(graph.id().clone()),
        }
    }

    fn group(&self) -> Group {
        match self {
            Self::Run(listed) => listed.group(),
            Self::Graph(graph) => graph.group(),
        }
    }

    fn changed_at(&self) -> &str {
        match self {
            Self::Run(listed) => &listed.run.updated_at,
            Self::Graph(graph) => graph.changed_at(),
        }
    }
}

/// What `filter` shows: what needs a person, what is under way, then what
/// ended, the last to change first in each.
pub fn list<'a>(
    workflows: &'a Workflows,
    coordination: Option<&'a Coordination>,
    filter: Filter,
) -> Vec<Entry<'a>> {
    let graphs = coordination.into_iter().flat_map(Coordination::graphs);
    let graphs = graphs.filter(|graph| filter.shows(graph.group()));
    let runs = workflows.list(filter).into_iter().map(Entry::Run);
    let mut entries: Vec<Entry<'a>> = runs.chain(graphs.map(Entry::Graph)).collect();
    // The server writes every time the same way, so they sort as text.
    entries.sort_by(|one, other| {
        let groups = one.group().cmp(&other.group());
        groups.then_with(|| other.changed_at().cmp(one.changed_at()))
    });
    entries
}

/// The filter the list opens with, as upstream's: what needs a person, else what
/// is under way, else everything. With one of them open, the first of those that
/// shows it.
pub fn opening_filter(workflows: &Workflows, coordination: Option<&Coordination>) -> Filter {
    let open = coordination.and_then(Coordination::open_graph);
    let opening = |filter: &Filter| match open {
        Some(graph) => filter.shows(graph.group()),
        None => !list(workflows, coordination, *filter).is_empty(),
    };
    if workflows.open_run().is_some() {
        return workflows.opening_filter();
    }
    [Filter::NeedsYou, Filter::Running]
        .into_iter()
        .find(opening)
        .unwrap_or(Filter::All)
}

#[cfg(test)]
mod tests;
