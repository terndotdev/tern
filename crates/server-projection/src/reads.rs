//! A thread's reads in own mode (`docs/server-orchestration.md`, "Thread reads in own mode"):
//! `orchestration.subscribeThread` and the history route, read from the owned database as
//! upstream reads them, byte for byte.
//!
//! Ported from `ws.ts` (`subscribeOrchestrationV2Thread`), `ThreadStream.ts`,
//! `threadHistoryPaging.ts`, `WireProjection.ts`, `ThreadLiveEventCoalescer.ts`,
//! `ThreadViewers.ts` and the reads of `ProjectionStore.ts` and `OrchestrationEventStore.ts`
//! they make. The payload a subscription reads, whether it resumes and with which events, and
//! the errors it fails with are `tern-server-projection-model`'s `thread_stream`.

mod events;
mod history;
mod listing;
mod projection;
mod questions;
mod records;
mod timeline;

pub use tern_server_projection_model::visibility;
use tern_server_projection_model::{bounded, js, paging};

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use rusqlite::Transaction;
use serde_json::{Map, Value, json};
use tern_server_projection_model::thread_stream::{
    self, LIVE_MAX_ITEMS, Unread, holds_cursor, mark_undefined, projection_error, read_cause,
    replay, wire_item,
};

use crate::legacy::Legacy;
use tern_server_store::db::Database;

pub use history::PageError;
pub use projection::fork_source_run_ids;
pub use projection::{ReadError, Record};
pub use tern_server_projection_model::history::index::IndexRow;
pub use tern_server_projection_model::thread_stream::{Opening, SubscribeInput, overflow};
pub use tern_server_projection_model::tool_output::{
    command_indicates_failure, rendered_attachment_id,
};

/// The threads clients view (`ThreadViewers`), which the provider commit batcher ranks first
/// once turns run in own mode (PR 9a).
#[derive(Default)]
pub struct Viewers(Mutex<HashMap<String, usize>>);

/// Counts a client viewing a thread until dropped.
pub struct Viewing {
    viewers: Arc<Viewers>,
    thread_id: String,
}

impl Viewers {
    // Viewer priority is optional. Disable it on poison, without disturbing subscriptions.
    fn counts(&self) -> Option<std::sync::MutexGuard<'_, HashMap<String, usize>>> {
        self.0
            .lock()
            .map_err(|_| {
                tracing::error!(
                    "Thread viewer tracking failed. Restart tern-server to restore priority."
                );
            })
            .ok()
    }

    pub fn view(self: &Arc<Self>, thread_id: &str) -> Option<Viewing> {
        *self.counts()?.entry(thread_id.to_owned()).or_default() += 1;
        Some(Viewing {
            viewers: self.clone(),
            thread_id: thread_id.to_owned(),
        })
    }

    pub fn is_viewed(&self, thread_id: &str) -> bool {
        self.counts()
            .is_some_and(|viewers| viewers.contains_key(thread_id))
    }
}

impl Drop for Viewing {
    fn drop(&mut self) {
        let Some(mut viewers) = self.viewers.counts() else {
            return;
        };
        if let Some(count) = viewers.get_mut(&self.thread_id) {
            *count -= 1;
            if *count == 0 {
                viewers.remove(&self.thread_id);
            }
        }
    }
}

pub struct Reads {
    db: Arc<Database>,
    legacy: Arc<Legacy>,
    pub viewers: Arc<Viewers>,
}

/// `getThreadProjection` as the wire carries it (`projectThreadProjectionForWire`), which a
/// launch answers with.
pub fn wire_projection(db: &Database, thread_id: &str) -> Result<Value, String> {
    let snapshot = db
        .snapshot(|transaction| {
            Ok::<_, rusqlite::Error>(projection::snapshot(transaction, thread_id))
        })
        .map_err(|error| error.to_string())?
        .map_err(|error| format!("{error:?}"))?;
    let mut value = bounded::projection_value(bounded::project_for_wire(snapshot.projection));
    js::to_wire(&mut value);
    Ok(value)
}

/// A thread's runs in ordinal order, as stored; an error for a thread that is not there.
pub fn thread_runs(db: &Database, thread_id: &str) -> Result<Value, String> {
    db.read(|transaction| {
        let exists = transaction
            .prepare_cached(
                "SELECT 1 FROM orchestration_v2_projection_threads WHERE thread_id = ?1",
            )?
            .exists([thread_id])?;
        if !exists {
            return Ok(None);
        }
        let mut statement = transaction.prepare_cached(
            "SELECT payload_json FROM orchestration_v2_projection_runs \
             WHERE thread_id = ?1 ORDER BY ordinal ASC",
        )?;
        let runs = statement
            .query_map([thread_id], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(Some(
            runs.iter()
                .filter_map(|run| serde_json::from_str::<Value>(run).ok())
                .collect::<Vec<_>>(),
        ))
    })
    .map_err(|error: rusqlite::Error| error.to_string())?
    .map(Value::Array)
    .ok_or_else(|| format!("No orchestration projection exists for thread {thread_id}."))
}

/// Shows `visit` every visible row of the thread in timeline order, its fork source's history
/// first, with the stored item of the ones whose type `reads` names, never more than a few items
/// at a time. Returns the thread and its own runs in ordinal order; an error for a thread that is
/// not there or was deleted.
pub fn walk_timeline(
    db: &Database,
    thread_id: &str,
    reads: impl Fn(&str) -> bool,
    visit: impl FnMut(&IndexRow, Option<&Record>),
) -> Result<(Record, Vec<Record>), ReadError> {
    db.snapshot(|transaction| timeline::walk(transaction, thread_id, reads, visit))
}

/// `getThreadRecords` for the agent tools (`records`): the thread and the `fields` asked for,
/// filtered by `filter`, as stored.
pub fn thread_records(
    db: &Database,
    thread_id: &str,
    fields: &[String],
    filter: &Map<String, Value>,
) -> Result<Value, Value> {
    db.snapshot(|transaction| records::thread_records(transaction, thread_id, fields, filter))
        .map(Value::Object)
        .map_err(|error| store_error(thread_id, &error))
}

/// `getRunCount`.
pub fn run_count(db: &Database, thread_id: &str) -> Result<Value, Value> {
    db.snapshot(|transaction| records::run_count(transaction, thread_id))
        .map(|count| json!(count))
        .map_err(|error| store_error(thread_id, &ReadError::Sqlite(error)))
}

/// `getTimelinePage` for `tern_thread_read` (`timeline`).
pub fn timeline_page(
    db: &Database,
    thread_id: &str,
    options: &Map<String, Value>,
) -> Result<Value, Value> {
    db.snapshot(|transaction| timeline::page(transaction, thread_id, options))
        .map_err(|error| store_error(thread_id, &error))
}

/// `listActiveThreads`, of one project or every one (`listing`).
pub fn active_threads(db: &Database, project_id: Option<&str>) -> Result<Value, String> {
    db.snapshot(|transaction| listing::active_threads(transaction, project_id))
        .map_err(|error| error.to_string())
}

/// `listActiveShellIndex` (`listing`).
pub fn active_shell_index(db: &Database) -> Result<Value, String> {
    db.snapshot(listing::active_shell_index)
        .map_err(|error| error.to_string())
}

/// Why a projection was not read, as the answers tell the reasons apart.
fn unread(error: &ReadError) -> Unread {
    match error {
        ReadError::NotFound => Unread::NotFound,
        ReadError::Unsupported(what) => Unread::Unsupported(what),
        ReadError::Payload | ReadError::Sqlite(_) => Unread::Failed,
    }
}

/// A read the agent tools make, failed, with the error's own text as its cause.
fn store_error(thread_id: &str, error: &ReadError) -> Value {
    thread_stream::store_error(thread_id, unread(error), &format!("{error:?}"))
}

/// What a read inside one transaction ends with.
enum Read<T> {
    Done(T),
    Failed(Value),
}

impl Reads {
    pub fn new(db: Arc<Database>, legacy: Arc<Legacy>) -> Arc<Self> {
        Arc::new(Self {
            db,
            legacy,
            viewers: Arc::default(),
        })
    }

    pub fn changes(&self) -> tokio::sync::watch::Receiver<u64> {
        self.db.changes()
    }

    /// The items a subscription opens with, or the error it fails with. It blocks.
    pub fn open(&self, input: &SubscribeInput) -> Result<Opening, Value> {
        let thread_id = input.thread_id.as_str();
        // `ensureLegacyTranscript` runs before the subscription reads anything.
        if let Err(error) = self.legacy.ensure(thread_id) {
            return Err(projection_error(
                thread_id,
                format!("Failed to hydrate migrated thread {thread_id}"),
                Some(error.cause(thread_id)),
            ));
        }
        let read = self.db.snapshot(|transaction| {
            Ok::<_, rusqlite::Error>(match input.after_sequence {
                Some(after) => resume(transaction, input, after)?,
                None => snapshot_opening(transaction, input),
            })
        });
        match read {
            Ok(Read::Done(opening)) => Ok(opening),
            Ok(Read::Failed(error)) => Err(error),
            Err(error) => Err(projection_error(
                thread_id,
                format!("Failed to load orchestration V2 thread {thread_id}"),
                Some(Value::String(error.to_string())),
            )),
        }
    }

    /// The thread's events after `cursor`, coalesced, and the sequence the next read follows.
    /// It reads at most one item past the live budget, which [`overflow`] then refuses. It
    /// blocks.
    pub fn live(&self, thread_id: &str, cursor: i64) -> Result<(Vec<Value>, i64), Value> {
        let (events, cursor) = self
            .db
            .snapshot(|transaction| {
                events::read(transaction, thread_id, cursor, i64::MAX, LIVE_MAX_ITEMS + 1)
            })
            .map_err(|error| {
                projection_error(
                    thread_id,
                    format!("Failed while streaming orchestration V2 thread {thread_id}"),
                    Some(Value::String(error.to_string())),
                )
            })?;
        let events = events::coalesce(events);
        let items = events
            .into_iter()
            .map(|mut event| {
                // The live tail carries the event this process committed, as upstream's sends
                // its decider's object: keys it left `undefined` go out as `null`.
                if let Some(keys) = self.db.undefined_keys(event.sequence)
                    && let Some(Value::Object(payload)) = event.item.pointer_mut("/event/payload")
                {
                    for key in keys {
                        mark_undefined(payload, key);
                    }
                }
                wire_item(event)
            })
            .collect();
        Ok((items, cursor))
    }

    /// `GET /api/orchestration/threads/:threadId/history` for a cursor. It blocks.
    pub fn history(&self, thread_id: &str, cursor: &str) -> Result<Value, PageError> {
        // The route decodes the cursor, then `getThreadHistoryPage` runs
        // `ensureProjectionTranscript` before it reads.
        paging::decode_cursor(cursor)?;
        self.legacy.ensure(thread_id).map_err(PageError::Import)?;
        self.db
            .snapshot(|transaction| history::page(transaction, thread_id, cursor))
    }
}

/// `snapshotThenLive`: the snapshot, then the tail after its sequence.
fn snapshot_opening(transaction: &Transaction<'_>, input: &SubscribeInput) -> Read<Opening> {
    let thread_id = input.thread_id.as_str();
    let snapshot = if input.bounded {
        projection::snapshot_window(transaction, thread_id)
    } else {
        projection::snapshot(transaction, thread_id)
    };
    match snapshot {
        Ok(snapshot) => {
            let cursor = snapshot.sequence;
            let mut item = if input.bounded {
                bounded::bounded_item(snapshot)
            } else {
                bounded::whole_item(snapshot)
            };
            if input.questions
                && let Some(questions) = questions(transaction, thread_id)
            {
                item["questions"] = questions;
            }
            Read::Done(Opening {
                items: vec![item],
                cursor,
            })
        }
        Err(error) => Read::Failed(projection_error(
            thread_id,
            format!("Failed to load orchestration V2 thread {thread_id}"),
            Some(read_cause(thread_id, unread(&error))),
        )),
    }
}

/// The thread's questions as the snapshot carries them. The conversation opens without the list
/// when it cannot be read, as from a server that has none.
fn questions(transaction: &Transaction<'_>, thread_id: &str) -> Option<Value> {
    let read = questions::read(transaction, thread_id)
        .map_err(|error| format!("{error:?}"))
        .and_then(|questions| serde_json::to_value(questions).map_err(|error| error.to_string()));
    read.inspect_err(|error| {
        tracing::warn!(thread_id, error, "Could not list the thread's questions.");
    })
    .ok()
}

/// A resume from `after`: the events since, unless a snapshot is shorter or the events are
/// gone.
fn resume(
    transaction: &Transaction<'_>,
    input: &SubscribeInput,
    after: i64,
) -> rusqlite::Result<Read<Opening>> {
    let thread_id = input.thread_id.as_str();
    let high_water = events::latest_sequence(transaction, thread_id)?;
    let pruned = events::pruned_through(transaction)?;
    if !holds_cursor(after, high_water, pruned) {
        return Ok(snapshot_opening(transaction, input));
    }
    let stats = events::replay_stats(transaction, thread_id, after, high_water)?;
    if stats.passes_limits() {
        return Ok(snapshot_opening(transaction, input));
    }
    // Retained creation events may describe deleted threads; a snapshot replaces the replay
    // only when one exists.
    if stats.has_create_event && events::has_shell(transaction, thread_id)? {
        return Ok(snapshot_opening(transaction, input));
    }
    let (replayed, _) = events::read(
        transaction,
        thread_id,
        after,
        high_water,
        events::MAX_REPLAY_EVENTS + 1,
    )?;
    let Some(replay) = replay(replayed) else {
        return Ok(snapshot_opening(transaction, input));
    };
    Ok(Read::Done(Opening {
        items: replay.into_iter().map(wire_item).collect(),
        cursor: high_water,
    }))
}

#[test]
fn poisoned_viewer_counts_disable_priority_and_can_be_dropped() {
    let viewers = Arc::new(Viewers::default());
    let first = viewers.view("t").unwrap();
    assert!(viewers.is_viewed("t"));
    let _ = std::panic::catch_unwind(|| {
        let _guard = viewers.0.lock().unwrap();
        panic!("interrupted update");
    });
    assert!(viewers.view("t").is_none());
    assert!(!viewers.is_viewed("t"));
    drop(first);
}
