//! The thread shells one read answers with: the rows it needs, the targets' own and the fork
//! sources their visible item counts read (`Rows`), the shells they become (`shells`), and the
//! snapshots that carry them (`Threads`, `Archived`). `tern-server-projection`'s `shell` reads
//! the rows.

use std::collections::{HashMap, HashSet};

use serde_json::{Map, Value, json};

use super::SCHEMA_VERSION;
use super::project::Project;
use super::rows::ThreadRow;
use super::thread::{self, Context, State, Unported};

/// `OrchestrationV2ThreadShellSnapshot`.
#[derive(Debug, Clone, PartialEq)]
pub struct Threads {
    pub snapshot_sequence: i64,
    pub threads: Vec<Value>,
    pub archived_threads: Vec<Value>,
}

/// The rows of the threads a read is for, then of every thread their history was forked from,
/// one row per thread in the order they were read.
pub struct Rows {
    targets: HashSet<String>,
    order: Vec<String>,
    by_id: HashMap<String, ThreadRow>,
    /// Fork sources named by a row and not looked at yet.
    sources: Vec<String>,
}

impl Rows {
    pub fn new(targets: Vec<ThreadRow>) -> Self {
        let mut order: Vec<String> = Vec::new();
        let mut by_id: HashMap<String, ThreadRow> = HashMap::new();
        for row in targets {
            // Keep the first position and replace the row on each repeat of the id.
            let id = row.thread_id.clone();
            if by_id.insert(id.clone(), row).is_none() {
                order.push(id);
            }
        }
        Self {
            targets: order.iter().cloned().collect(),
            sources: order
                .iter()
                .filter_map(|id| by_id[id].fork_source().map(str::to_owned))
                .collect(),
            order,
            by_id,
        }
    }

    /// The next fork source to read, one no row was read for.
    pub fn next_source(&mut self) -> Option<String> {
        while let Some(source) = self.sources.pop() {
            if !self.by_id.contains_key(&source) {
                return Some(source);
            }
        }
        None
    }

    /// Adds the row read for a source, whose own source is read too.
    pub fn add_source(&mut self, source_id: String, row: ThreadRow) {
        if let Some(next) = row.fork_source() {
            self.sources.push(next.to_owned());
        }
        self.order.push(source_id.clone());
        self.by_id.insert(source_id, row);
    }

    /// The ids of the threads read.
    pub fn ids(&self) -> &[String] {
        &self.order
    }

    fn rows(&self) -> impl Iterator<Item = &ThreadRow> {
        self.order.iter().map(|id| &self.by_id[id])
    }

    /// The threads a row was forked from, each once, whose runs and item counts a fork inherits.
    pub fn fork_sources(&self) -> Vec<String> {
        let mut sources: Vec<String> = Vec::new();
        for row in self.rows() {
            if let Some(source) = row.fork_source()
                && !sources.iter().any(|known| known == source)
            {
                sources.push(source.to_owned());
            }
        }
        sources
    }

    /// The runs running now, whose own items may still be working.
    pub fn running(&self) -> Vec<String> {
        self.rows()
            .filter(|row| row.active_run_status.text() == Some(Some("running")))
            .filter_map(|row| row.active_run_id.text().flatten().map(str::to_owned))
            .collect()
    }

    /// `decodeShellSnapshot`: the targets' shells, active ones and archived ones, or the thread
    /// whose shell cannot be sent and why.
    pub fn shells(
        &self,
        context: &Context,
    ) -> Result<(Vec<Value>, Vec<Value>), (String, Unported)> {
        let mut states: HashMap<String, State> = HashMap::new();
        let mut shell_order: Vec<String> = Vec::new();
        for row in self.rows() {
            let state = thread::state(row, context).map_err(|why| (row.thread_id.clone(), why))?;
            if self.targets.contains(&row.thread_id) {
                shell_order.push(state.id.clone());
            }
            states.insert(state.id.clone(), state);
        }
        let mut threads = Vec::new();
        let mut archived_threads = Vec::new();
        for id in &shell_order {
            let state = &states[id];
            let visible = thread::visible_item_count(id, &states, &HashSet::new());
            let shell = thread::shell(state, visible).map_err(|why| (id.clone(), why))?;
            if state.archived {
                archived_threads.push(shell);
            } else {
                threads.push(shell);
            }
        }
        Ok((threads, archived_threads))
    }
}

/// What `getArchivedShellSnapshot` reads in one transaction (`loadShellSnapshotParts`).
#[derive(Debug, Clone)]
pub struct Archived {
    pub snapshot_sequence: i64,
    pub projects: Vec<Project>,
    pub threads: Vec<Value>,
}

/// `OrchestrationV2ArchivedShellSnapshot`, with each project's repository identity.
pub fn archived_answer(archived: &Archived, identities: &[Value]) -> Value {
    let projects: Vec<Value> = archived
        .projects
        .iter()
        .zip(identities)
        .map(|(project, identity)| project.shell(identity))
        .collect();
    let mut answer = Map::new();
    answer.insert("schemaVersion".to_owned(), json!(SCHEMA_VERSION));
    answer.insert(
        "snapshotSequence".to_owned(),
        json!(archived.snapshot_sequence),
    );
    answer.insert("projects".to_owned(), Value::Array(projects));
    answer.insert("threads".to_owned(), Value::Array(archived.threads.clone()));
    Value::Object(answer)
}
