//! What `orchestration.subscribeThread` (`subscribeOrchestrationV2Thread` in `ws.ts`) decides:
//! the payload it reads (`SubscribeInput`), whether a cursor resumes and with which events
//! (`holds_cursor`, `ReplayStats`, `replay`), when a client has fallen too far behind
//! (`overflow`), and the errors a thread's reads fail with (`projection_error`, `read_cause`,
//! `store_error`).
//!
//! `tern-server-projection`'s `reads` reads the thread and its events and sends the items.

use serde_json::{Map, Value, json};
use tern_server_wire::schema::js_trim;

use crate::js;
use crate::thread::field_order;
use crate::thread_events::{Event, MAX_REPLAY_BYTES, MAX_REPLAY_EVENTS, coalesce, encoded_bytes};

/// `THREAD_RESUME_MAX_REPLAY_EVENTS`, `LIVE_STREAM_MAX_ITEMS` and the byte budget a client may
/// fall behind by before its stream fails (`LiveStreamBudget.ts`).
pub const LIVE_MAX_ITEMS: i64 = 1_000;
const LIVE_MAX_BYTES: usize = 8 * 1024 * 1024;

/// What tern sends to `orchestration.subscribeThread` (`OrchestrationV2SubscribeThreadInput`).
/// The other `accept*` flags opt in to encodings a server may leave out, and own mode does.
#[derive(Debug, Clone)]
pub struct SubscribeInput {
    pub thread_id: String,
    pub after_sequence: Option<i64>,
    pub completion_marker: bool,
    pub bounded: bool,
    /// Whether a snapshot comes with the thread's questions, which only tern asks for.
    pub questions: bool,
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
            questions: flag("acceptQuestions")?,
        })
    }
}

/// How a subscription opens: the items to send first, and the sequence its live tail follows.
pub struct Opening {
    pub items: Vec<Value>,
    pub cursor: i64,
}

/// `OrchestrationV2GetThreadProjectionError`.
pub fn projection_error(thread_id: &str, message: String, cause: Option<Value>) -> Value {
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

/// Why a projection was not read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unread {
    /// No thread, or a deleted one.
    NotFound,
    /// A thread own mode does not read yet, named for the answer.
    Unsupported(&'static str),
    /// The database failed, or a stored payload is not a JSON object.
    Failed,
}

/// The cause upstream gives a projection read that failed, wrapped by the orchestrator.
pub fn read_cause(thread_id: &str, why: Unread) -> Value {
    let inner = match why {
        Unread::NotFound => json!({
            "name": "ProjectionStoreThreadNotFoundError",
            "message": format!("No orchestration projection exists for thread {thread_id}."),
        }),
        Unread::Unsupported(what) => {
            Value::String(format!("tern-server does not read {what} yet."))
        }
        Unread::Failed => json!({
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

/// A read the agent tools make, failed: upstream's tagged store error, which the bridge reads,
/// with `cause` for any failure but a missing thread.
pub fn store_error(thread_id: &str, why: Unread, cause: &str) -> Value {
    match why {
        Unread::NotFound => json!({
            "_tag": "ProjectionStoreThreadNotFoundError",
            "threadId": thread_id,
            "message": format!("Thread {thread_id} was not found."),
        }),
        Unread::Unsupported(_) | Unread::Failed => json!({
            "_tag": "ProjectionStoreReadError",
            "threadId": thread_id,
            "message": format!("Failed to read thread {thread_id}."),
            "cause": cause,
        }),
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
pub fn mark_undefined(payload: &mut Map<String, Value>, key: &str) {
    if payload.contains_key(key) {
        return;
    }
    let order: Vec<&str> = field_order().collect();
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

/// The event as the wire carries it.
pub fn wire_item(event: Event) -> Value {
    let mut item = event.item;
    js::to_wire(&mut item);
    item
}

/// Whether the event log still holds what a client at `after` has missed. An idle thread's
/// cursor sits at its own `high_water`: nothing was missed, whatever was `pruned`.
pub fn holds_cursor(after: i64, high_water: i64, pruned: i64) -> bool {
    after == high_water || (after < high_water && after >= pruned)
}

/// `getAgentReplayStats`.
#[derive(Debug, Clone, Copy)]
pub struct ReplayStats {
    pub event_count: i64,
    pub raw_payload_bytes: i64,
    pub has_create_event: bool,
}

impl ReplayStats {
    /// Whether a snapshot is shorter than the stored events, before any is read.
    pub fn passes_limits(&self) -> bool {
        self.event_count > MAX_REPLAY_EVENTS || self.raw_payload_bytes > MAX_REPLAY_BYTES
    }
}

/// The events a resume replays, or `None` when a snapshot is shorter.
pub fn replay(events: Vec<Event>) -> Option<Vec<Event>> {
    // A deleted thread reads as gone: its replay starts at the deletion.
    let start = events
        .iter()
        .rposition(|event| event.kind == "thread.deleted")
        .unwrap_or(0);
    let replay = coalesce(events.into_iter().skip(start).collect());
    (replay.len() as i64 <= MAX_REPLAY_EVENTS && encoded_bytes(&replay) <= MAX_REPLAY_BYTES)
        .then_some(replay)
}
