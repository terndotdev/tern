//! The shell's read model: thread shells and project shells read from upstream's projection as
//! `readShellSnapshot` (`orchestration-v2/ProjectionStore.ts`) and `listShells`
//! (`orchestration-v2/ProjectStore.ts`) read them, for `orchestration.getArchivedShellSnapshot`
//! and the shell stream.

pub mod events;
pub mod project;
pub mod rows;
pub mod stream;

pub use tern_server_projection_model::shell::{items, schemas, thread, tools};

use std::collections::{HashMap, HashSet};

use serde_json::{Map, Value, json};

use self::project::Project;
use self::rows::{Filter, Location, ThreadRow};
use self::thread::{Context, PendingItem, ProviderThread, State, Unported};
use tern_server_store::Snapshot;

const THREADS: &str = "orchestration_v2_projection_threads";
const RUNS: &str = "orchestration_v2_projection_runs";
const PROVIDER_THREADS: &str = "orchestration_v2_projection_provider_threads";
const TURN_ITEMS: &str = "orchestration_v2_projection_turn_items";

/// Logs the row a read refused, after the field it refused when a decoder named one, so a
/// refusal in real data can be traced at debug level.
pub(crate) fn refused(table: &str, id: &str, why: Unported) {
    tracing::debug!(table, id, ?why, "shell row not read");
}

pub use tern_server_store::baseline::SCHEMA_VERSION;

// The snapshots the read model builds name the version the database's projections are at.
const _: () = assert!(SCHEMA_VERSION == tern_server_projection_model::shell::SCHEMA_VERSION);

/// `OrchestrationV2ThreadShellSnapshot`.
#[derive(Debug, Clone, PartialEq)]
pub struct Threads {
    pub snapshot_sequence: i64,
    pub threads: Vec<Value>,
    pub archived_threads: Vec<Value>,
}

/// What a read found: a value Rust sends, or why upstream must answer.
pub type Read<T> = Result<T, Unported>;

/// `readShellSnapshotRows` and `decodeShellSnapshot`: the shells of the threads `filter`
/// selects, with the fork sources their visible item counts read.
pub fn threads(snapshot: &Snapshot<'_>, filter: &Filter<'_>) -> rusqlite::Result<Read<Threads>> {
    let targets = rows::thread_rows(snapshot, filter)?;
    let target_ids: HashSet<String> = targets.iter().map(|row| row.thread_id.clone()).collect();
    let mut order: Vec<String> = Vec::new();
    let mut by_id: HashMap<String, ThreadRow> = HashMap::new();
    for row in targets {
        // Keep the first position and replace the row on each repeat of the id.
        let id = row.thread_id.clone();
        if by_id.insert(id.clone(), row).is_none() {
            order.push(id);
        }
    }
    let mut pending_sources: Vec<String> = order
        .iter()
        .filter_map(|id| by_id[id].fork_source().map(str::to_owned))
        .collect();
    while let Some(source_id) = pending_sources.pop() {
        if by_id.contains_key(&source_id) {
            continue;
        }
        let source = rows::thread_rows(
            snapshot,
            &Filter {
                thread_id: Some(&source_id),
                location: Location::Any,
                thread_ids: None,
                include_deleted: true,
            },
        )?
        .into_iter()
        .next();
        let Some(source) = source else {
            continue;
        };
        if let Some(next) = source.fork_source() {
            pending_sources.push(next.to_owned());
        }
        order.push(source_id.clone());
        by_id.insert(source_id, source);
    }
    let rows: Vec<&ThreadRow> = order.iter().map(|id| &by_id[id]).collect();
    let mut fork_sources: Vec<String> = Vec::new();
    for row in &rows {
        if let Some(source) = row.fork_source()
            && !fork_sources.iter().any(|known| known == source)
        {
            fork_sources.push(source.to_owned());
        }
    }

    let mut context = Context::default();
    if !fork_sources.is_empty() {
        for run in rows::run_rows(snapshot, &fork_sources)? {
            let read = match thread::run(run.ordinal, run.rolled_back_at.as_deref()) {
                Ok(read) => read,
                Err(why) => {
                    refused(RUNS, &run.run_id, why);
                    return Ok(Err(why));
                }
            };
            context
                .runs
                .entry(run.thread_id)
                .or_default()
                .insert(run.run_id, read);
        }
        for (thread_id, run_id, count) in rows::run_item_counts(snapshot, &fork_sources)? {
            context
                .run_item_counts
                .entry(thread_id)
                .or_default()
                .push((run_id, count));
        }
    }
    let sequence = rows::thread_sequence(snapshot)?;
    if !order.is_empty() {
        context.item_counts = rows::item_counts(snapshot, &order)?;
        for (thread_id, payload) in rows::provider_thread_rows(snapshot, &order)? {
            match ProviderThread::read(&thread_id, &payload) {
                Ok(Some((key, thread))) => context
                    .provider_threads
                    .entry(key)
                    .or_default()
                    .push(thread),
                Ok(None) => {}
                Err(why) => {
                    refused(PROVIDER_THREADS, &thread_id, why);
                    return Ok(Err(why));
                }
            }
        }
        let running: Vec<String> = rows
            .iter()
            .filter(|row| row.active_run_status.text() == Some(Some("running")))
            .filter_map(|row| row.active_run_id.text().flatten().map(str::to_owned))
            .collect();
        for item in rows::pending_turn_items(snapshot, &order, &running)? {
            match PendingItem::read(&item.payload_json, item.owning_provider_instance_id) {
                Ok(read) => context
                    .pending
                    .entry(item.thread_id)
                    .or_default()
                    .push(read),
                Err(why) => {
                    refused(TURN_ITEMS, &item.thread_id, why);
                    return Ok(Err(why));
                }
            }
        }
    }

    let mut states: HashMap<String, State> = HashMap::new();
    let mut shell_order: Vec<String> = Vec::new();
    for row in &rows {
        let state = match thread::state(row, &context) {
            Ok(state) => state,
            Err(why) => {
                refused(THREADS, &row.thread_id, why);
                return Ok(Err(why));
            }
        };
        if target_ids.contains(&row.thread_id) {
            shell_order.push(state.id.clone());
        }
        states.insert(state.id.clone(), state);
    }
    let mut threads = Vec::new();
    let mut archived_threads = Vec::new();
    for id in &shell_order {
        let state = &states[id];
        let visible = thread::visible_item_count(id, &states, &HashSet::new());
        let shell = match thread::shell(state, visible) {
            Ok(shell) => shell,
            Err(why) => {
                refused(THREADS, id, why);
                return Ok(Err(why));
            }
        };
        if state.archived {
            archived_threads.push(shell);
        } else {
            threads.push(shell);
        }
    }
    Ok(Ok(Threads {
        snapshot_sequence: sequence,
        threads,
        archived_threads,
    }))
}

/// Every project not deleted, oldest first, without repository identities.
pub fn projects(snapshot: &Snapshot<'_>) -> rusqlite::Result<Read<Vec<Project>>> {
    Ok(project::rows(snapshot)?.iter().map(project::read).collect())
}

/// What `getArchivedShellSnapshot` reads in one transaction (`loadShellSnapshotParts`).
#[derive(Debug, Clone)]
pub struct Archived {
    pub snapshot_sequence: i64,
    pub projects: Vec<Project>,
    pub threads: Vec<Value>,
}

pub fn archived(snapshot: &Snapshot<'_>) -> rusqlite::Result<Read<Archived>> {
    let threads = match threads(
        snapshot,
        &Filter {
            thread_id: None,
            location: Location::Archive,
            thread_ids: None,
            include_deleted: false,
        },
    )? {
        Ok(threads) => threads,
        Err(why) => return Ok(Err(why)),
    };
    let projects = match projects(snapshot)? {
        Ok(projects) => projects,
        Err(why) => return Ok(Err(why)),
    };
    Ok(Ok(Archived {
        snapshot_sequence: rows::application_sequence(snapshot)?,
        projects,
        threads: threads.archived_threads,
    }))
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
