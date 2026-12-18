//! A thread's reads in own mode (`docs/server-orchestration.md`, "Thread reads in own mode"):
//! `orchestration.subscribeThread` and the history route, read from the owned database as
//! upstream reads them, byte for byte.
//!
//! Ported from `ws.ts` (`subscribeOrchestrationV2Thread`), `ThreadStream.ts`,
//! `threadHistoryPaging.ts`, `WireProjection.ts`, `ThreadLiveEventCoalescer.ts`,
//! `ThreadViewers.ts` and the reads of `ProjectionStore.ts` and `OrchestrationEventStore.ts`
//! they make.

mod bounded;
mod events;
mod history;
mod listing;
mod projection;
mod records;
mod wire;

pub use tern_server_projection_model::visibility;
use tern_server_projection_model::{js, paging};

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use rusqlite::Transaction;
use serde_json::{Map, Value, json};

use crate::legacy::Legacy;
use tern_server_store::db::Database;
use tern_server_wire::schema::js_trim;

pub use history::PageError;
pub use projection::ReadError;
pub use projection::fork_source_run_ids;
pub use tern_server_projection_model::tool_output::{
    command_indicates_failure, rendered_attachment_id,
};

/// `THREAD_RESUME_MAX_REPLAY_EVENTS`, `LIVE_STREAM_MAX_ITEMS` and the byte budget a client may
/// fall behind by before its stream fails (`LiveStreamBudget.ts`).
const LIVE_MAX_ITEMS: i64 = 1_000;
const LIVE_MAX_BYTES: usize = 8 * 1024 * 1024;

/// What tern sends to `orchestration.subscribeThread` (`OrchestrationV2SubscribeThreadInput`).
/// The other `accept*` flags opt in to encodings a server may leave out, and own mode does.
#[derive(Debug, Clone)]
pub struct SubscribeInput {
    pub thread_id: String,
    pub after_sequence: Option<i64>,
    pub completion_marker: bool,
    pub bounded: bool,
}

impl SubscribeInput {
    /// `None` for a payload the schema refuses.
    pub fn read(payload: &Value) -> Option<Self> {
        let object = payload.as_object()?;
        let thread_id = js_trim(object.get("threadId")?.as_str()?);
        if thread_id.is_empty() {
            return None;
        }
        let flag = |key: &str| match object.get(key) {
            None => Some(false),
            Some(Value::Bool(value)) => Some(*value),
            Some(_) => None,
        };
        for key in [
            "acceptDeferredWork",
            "acceptCompactTurnItems",
            "acceptDedupedBodies",
            "acceptCompactIds",
        ] {
            flag(key)?;
        }
        let after_sequence = match object.get("afterSequence") {
            None => None,
            Some(value) => Some(
                value
                    .as_f64()
                    .filter(|value| value.fract() == 0.0 && *value >= 0.0)
                    .map(|value| value as i64)?,
            ),
        };
        Some(Self {
            thread_id: thread_id.to_owned(),
            after_sequence,
            completion_marker: flag("requestCompletionMarker")?,
            bounded: flag("acceptBoundedSnapshot")?,
        })
    }
}

/// How a subscription opens: the items to send first, and the sequence its live tail follows.
pub struct Opening {
    pub items: Vec<Value>,
    pub cursor: i64,
}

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

/// `OrchestrationV2GetThreadProjectionError`.
fn projection_error(thread_id: &str, message: String, cause: Option<Value>) -> Value {
    let mut error = Map::new();
    error.insert(
        "_tag".into(),
        "OrchestrationV2GetThreadProjectionError".into(),
    );
    error.insert("threadId".into(), thread_id.into());
    error.insert("message".into(), message.into());
    if let Some(cause) = cause {
        error.insert("cause".into(), cause);
    }
    Value::Object(error)
}

/// The cause upstream gives a projection read that failed, wrapped by the orchestrator.
fn read_cause(thread_id: &str, error: &projection::ReadError) -> Value {
    let inner = match error {
        projection::ReadError::NotFound => json!({
            "name": "ProjectionStoreThreadNotFoundError",
            "message": format!("No orchestration projection exists for thread {thread_id}."),
        }),
        projection::ReadError::Unsupported(what) => {
            Value::String(format!("tern-server does not read {what} yet."))
        }
        projection::ReadError::Payload | projection::ReadError::Sqlite(_) => json!({
            "name": "ProjectionStoreReadError",
            "message": format!("Failed to read orchestration projection for thread {thread_id}."),
        }),
    };
    json!({
        "name": "OrchestratorProjectionError",
        "message": format!("Failed to load orchestration projection for thread {thread_id}."),
        "cause": inner,
    })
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
    let mut value = bounded::projection_value(&bounded::project_for_wire(snapshot.projection));
    js::to_wire(&mut value);
    Ok(value)
}

/// `getThreadProjection` as upstream's store returns it, unbounded, for the Git actions' thread
/// context, which the bridge decodes.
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

pub fn full_projection(db: &Database, thread_id: &str) -> Result<Value, String> {
    let snapshot = db
        .snapshot(|transaction| {
            Ok::<_, rusqlite::Error>(projection::snapshot(transaction, thread_id))
        })
        .map_err(|error| error.to_string())?
        .map_err(|error| format!("{error:?}"))?;
    let mut value = bounded::projection_value(&snapshot.projection);
    js::to_wire(&mut value);
    Ok(value)
}

/// A read the agent tools make, failed: upstream's tagged store error, which the bridge reads.
fn store_error(thread_id: &str, error: ReadError) -> Value {
    match error {
        ReadError::NotFound => json!({
            "_tag": "ProjectionStoreThreadNotFoundError",
            "threadId": thread_id,
            "message": format!("Thread {thread_id} was not found."),
        }),
        other => json!({
            "_tag": "ProjectionStoreReadError",
            "threadId": thread_id,
            "message": format!("Failed to read thread {thread_id}."),
            "cause": format!("{other:?}"),
        }),
    }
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
        .map_err(|error| store_error(thread_id, error))
}

/// `getRunCount`.
pub fn run_count(db: &Database, thread_id: &str) -> Result<Value, Value> {
    db.snapshot(|transaction| records::run_count(transaction, thread_id))
        .map(|count| json!(count))
        .map_err(|error| store_error(thread_id, ReadError::Sqlite(error)))
}

/// `getTimelinePage` for `tern_thread_read` (`records`).
pub fn timeline_page(
    db: &Database,
    thread_id: &str,
    options: &Map<String, Value>,
) -> Result<Value, Value> {
    db.snapshot(|transaction| records::timeline_page(transaction, thread_id, options))
        .map_err(|error| store_error(thread_id, error))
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

/// `LiveStreamBufferError` once the items a subscription has not sent pass
/// `LiveStreamBudget`'s limits.
pub fn overflow(thread_id: &str, pending: &[Value]) -> Option<Value> {
    let bytes: usize = pending.iter().map(js::json_bytes).sum();
    (pending.len() as i64 > LIVE_MAX_ITEMS || bytes > LIVE_MAX_BYTES).then(|| {
        projection_error(
            thread_id,
            format!("Failed while streaming orchestration V2 thread {thread_id}"),
            Some(json!({
                "_tag": "LiveStreamBufferError",
                "message": "The live event buffer is full. Resume from the last received sequence.",
            })),
        )
    })
}

/// Puts an `undefined` key back where the thread schema has it.
fn mark_undefined(payload: &mut Map<String, Value>, key: &str) {
    if payload.contains_key(key) {
        return;
    }
    let order: Vec<&str> = crate::thread::field_order().collect();
    let Some(position) = order.iter().position(|field| *field == key) else {
        return;
    };
    let index = order[..position]
        .iter()
        .rev()
        .find_map(|previous| payload.keys().position(|key| key == previous))
        .map_or(0, |index| index + 1);
    payload.shift_insert(index, key.to_owned(), js::undefined());
}

fn wire_item(event: events::Event) -> Value {
    let mut item = event.item;
    js::to_wire(&mut item);
    item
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
            let item = if input.bounded {
                bounded::bounded_item(snapshot)
            } else {
                bounded::whole_item(snapshot)
            };
            Read::Done(Opening {
                items: vec![item],
                cursor,
            })
        }
        Err(error) => Read::Failed(projection_error(
            thread_id,
            format!("Failed to load orchestration V2 thread {thread_id}"),
            Some(read_cause(thread_id, &error)),
        )),
    }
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
    // An idle thread's cursor sits at its own high-water: nothing was missed.
    if after > high_water || (after < high_water && after < pruned) {
        return Ok(snapshot_opening(transaction, input));
    }
    let stats = events::replay_stats(transaction, thread_id, after, high_water)?;
    if stats.event_count > events::MAX_REPLAY_EVENTS
        || stats.raw_payload_bytes > events::MAX_REPLAY_BYTES
    {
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
    // A deleted thread reads as gone: its replay starts at the deletion.
    let start = replayed
        .iter()
        .rposition(|event| event.kind == "thread.deleted")
        .unwrap_or(0);
    let replay = events::coalesce(replayed.into_iter().skip(start).collect());
    if replay.len() as i64 > events::MAX_REPLAY_EVENTS
        || events::encoded_bytes(&replay) > events::MAX_REPLAY_BYTES
    {
        return Ok(snapshot_opening(transaction, input));
    }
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
