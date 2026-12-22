//! The shell's read model: thread shells and project shells read from upstream's projection as
//! `readShellSnapshot` (`orchestration-v2/ProjectionStore.ts`) and `listShells`
//! (`orchestration-v2/ProjectStore.ts`) read them, for `orchestration.getArchivedShellSnapshot`
//! and the shell stream.

pub mod events;
pub mod project;
pub mod rows;
pub mod stream;

pub use tern_server_projection_model::shell::threads::{Archived, Threads, archived_answer};
pub use tern_server_projection_model::shell::{items, schemas, thread, tools};

use self::project::Project;
use self::rows::{Filter, Location};
use self::thread::{Context, PendingItem, ProviderThread, Unported};
use tern_server_projection_model::shell::threads::Rows;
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

/// What a read found: a value Rust sends, or why upstream must answer.
pub type Read<T> = Result<T, Unported>;

/// `readShellSnapshotRows` and `decodeShellSnapshot`: the shells of the threads `filter`
/// selects, with the fork sources their visible item counts read.
pub fn threads(snapshot: &Snapshot<'_>, filter: &Filter<'_>) -> rusqlite::Result<Read<Threads>> {
    let targets = rows::thread_rows(snapshot, filter)?;
    let mut rows = Rows::new(targets);
    while let Some(source_id) = rows.next_source() {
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
        if let Some(source) = source {
            rows.add_source(source_id, source);
        }
    }
    let fork_sources = rows.fork_sources();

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
    if !rows.ids().is_empty() {
        context.item_counts = rows::item_counts(snapshot, rows.ids())?;
        for (thread_id, payload) in rows::provider_thread_rows(snapshot, rows.ids())? {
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
        for item in rows::pending_turn_items(snapshot, rows.ids(), &rows.running())? {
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

    let (threads, archived_threads) = match rows.shells(&context) {
        Ok(shells) => shells,
        Err((thread_id, why)) => {
            refused(THREADS, &thread_id, why);
            return Ok(Err(why));
        }
    };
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
