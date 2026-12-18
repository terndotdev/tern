//! A thread's stored events as `subscribeThread` sends them: a stored row as a wire event
//! (`metadataForV2Event`, projected with `projectDomainEventForWire`), the live updates
//! `coalesceLiveUpdatedEvents` drops for a later one, and the replay's size
//! (`threadReplayEncodedBytes`) with the limits a resume replays within.
//!
//! `tern-server-projection` reads the rows from `orchestration_events` and hands them in.

use std::collections::{HashMap, HashSet};

use serde_json::{Map, Value};

use crate::js;
use crate::wire;

/// `THREAD_RESUME_MAX_REPLAY_EVENTS`.
pub const MAX_REPLAY_EVENTS: i64 = 128;
/// `THREAD_RESUME_MAX_REPLAY_ENCODED_BYTES` and `THREAD_RESUME_MAX_RAW_PAYLOAD_BYTES`.
pub const MAX_REPLAY_BYTES: i64 = 1_048_576;
/// The event types `OrchestrationV2DomainEvent` knows; a replay skips the rest.
const KNOWN_TYPES: &[&str] = &[
    "thread.created",
    "thread.archived",
    "thread.unarchived",
    "thread.deleted",
    "thread.settled",
    "thread.unsettled",
    "thread.snoozed",
    "thread.unsnoozed",
    "thread.pinned",
    "thread.auto-settle-set",
    "thread.unpinned",
    "thread.pin-reordered",
    "thread.active-reordered",
    "thread.tags-updated",
    "thread.tool-overrides-updated",
    "thread.visited",
    "thread.marked-unread",
    "thread.metadata-updated",
    "thread.pull-request-synced",
    "thread.issue-synced",
    "thread.runtime-mode-updated",
    "thread.interaction-mode-updated",
    "thread.model-selection-updated",
    "thread.provider-switched",
    "thread.guest-share-updated",
    "thread.pull-request-link-updated",
    "thread.visit-recorded",
    "run.created",
    "run.updated",
    "run.background-work-cancelled",
    "run.output-submitted",
    "run-attempt.created",
    "run-attempt.updated",
    "node.updated",
    "subagent.updated",
    "provider-session.attached",
    "provider-session.updated",
    "provider-session.detached",
    "provider-thread.updated",
    "provider-turn.updated",
    "runtime-request.updated",
    "message.updated",
    "turn-item.updated",
    "plan.updated",
    "checkpoint-scope.created",
    "checkpoint.captured",
    "checkpoint.rollback-requested",
    "context-handoff.updated",
    "context-transfer.created",
    "context-transfer.updated",
];

/// The fields `metadataForV2Event` keeps beside the payload, in the event schema's order.
const METADATA_FIELDS: &[&str] = &[
    "runId",
    "nodeId",
    "driver",
    "providerInstanceId",
    "rawEventId",
];

/// One event as the stream sends it: `{ kind: "event", sequence, event }`, with keys upstream
/// set to `undefined` still marked (`js::to_wire` sends them).
#[derive(Debug, Clone)]
pub struct Event {
    pub sequence: i64,
    pub thread_id: String,
    pub run_id: Option<String>,
    pub kind: String,
    pub item: Value,
}

/// The time as `toISOString` writes it.
fn iso(text: &str) -> String {
    text.parse::<jiff::Timestamp>()
        .map(|time| time.strftime("%Y-%m-%dT%H:%M:%S%.3fZ").to_string())
        .unwrap_or_else(|_| text.to_owned())
}

/// A stored row as a wire event, or `None` for a type a replay skips.
pub fn event(
    sequence: i64,
    event_id: String,
    thread_id: String,
    kind: String,
    occurred_at: &str,
    payload: &str,
    metadata: &str,
) -> Option<Event> {
    if !KNOWN_TYPES.contains(&kind.as_str()) {
        return None;
    }
    let payload: Value = serde_json::from_str(payload).ok()?;
    let metadata: Map<String, Value> = js::parse_object(metadata).unwrap_or_default();
    let mut event = Map::new();
    event.insert("id".into(), Value::String(event_id));
    event.insert("threadId".into(), Value::String(thread_id.clone()));
    for key in METADATA_FIELDS {
        if let Some(value) = metadata.get(*key).filter(|value| !value.is_null()) {
            event.insert((*key).to_owned(), value.clone());
        }
    }
    let run_id = metadata
        .get("runId")
        .and_then(Value::as_str)
        .map(str::to_owned);
    event.insert("occurredAt".into(), Value::String(iso(occurred_at)));
    event.insert("type".into(), Value::String(kind.clone()));
    let payload = wire::decode_defaults(&kind, payload);
    event.insert(
        "payload".into(),
        wire::project_event_payload(&kind, payload),
    );
    let mut item = Map::new();
    item.insert("kind".into(), "event".into());
    item.insert("sequence".into(), sequence.into());
    item.insert("event".into(), Value::Object(event));
    let item = Value::Object(item);
    Some(Event {
        sequence,
        thread_id,
        run_id,
        kind,
        item,
    })
}

/// `coalescibleUpdateKey`: streaming updates that replace the whole entity they name.
fn coalescible_key(event: &Event) -> Option<String> {
    let payload = &event.item["event"]["payload"];
    let prefix = format!(
        "{}\u{0}{}\u{0}{}",
        event.thread_id,
        event.run_id.as_deref().unwrap_or(""),
        event.kind
    );
    let text = |key: &str| payload.get(key).and_then(Value::as_str);
    let streaming = payload.get("streaming") == Some(&Value::Bool(true));
    match event.kind.as_str() {
        "message.updated" => (text("role") == Some("assistant") && streaming)
            .then(|| format!("{prefix}\u{0}{}", text("id").unwrap_or_default())),
        "turn-item.updated" if text("status") == Some("running") => {
            let kind = text("type").unwrap_or_default();
            let coalesces = match kind {
                "assistant_message" | "reasoning" => streaming,
                "command_execution" | "file_change" | "file_search" | "web_search"
                | "dynamic_tool" => true,
                _ => false,
            };
            coalesces.then(|| format!("{prefix}\u{0}{kind}\u{0}{}", text("id").unwrap_or_default()))
        }
        _ => None,
    }
}

/// `coalesceLiveUpdatedEvents`: each update keeps its place, a later one for the same entity
/// drops it.
pub fn coalesce(events: Vec<Event>) -> Vec<Event> {
    let mut latest: HashMap<String, usize> = HashMap::new();
    let mut pending: HashMap<String, String> = HashMap::new();
    let mut superseded = HashSet::new();
    for (index, event) in events.iter().enumerate() {
        let Some(key) = coalescible_key(event) else {
            latest.clear();
            pending.clear();
            continue;
        };
        if pending
            .get(&event.kind)
            .is_some_and(|pending| *pending != key)
        {
            latest.clear();
        }
        pending.insert(event.kind.clone(), key.clone());
        if let Some(previous) = latest.insert(key, index) {
            superseded.insert(previous);
        }
    }
    events
        .into_iter()
        .enumerate()
        .filter(|(index, _)| !superseded.contains(index))
        .map(|(_, event)| event)
        .collect()
}

/// `threadReplayEncodedBytes`: the replay's JSON size, stopping once past the limit.
pub fn encoded_bytes(events: &[Event]) -> i64 {
    let mut total = 0_i64;
    for event in events {
        total += js::json_bytes(&event.item) as i64;
        if total > MAX_REPLAY_BYTES {
            break;
        }
    }
    total
}
