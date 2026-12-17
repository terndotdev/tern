//! Storing a thread's domain events as `EventSink` writes them: each `turn-item.updated` gets its
//! position first (`normalizeEvents`, `TurnItemPositionStore`), each event is appended
//! (`appendAgentEvents`) and projected (`ProjectionStore.apply`), and an event that is not a
//! thread event moves the thread's `updatedAt` (`writeThreadTouches`), at once or, in a provider
//! batch, once at its end.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

use regex::Regex;

use rusqlite::{OptionalExtension, Transaction, params};
use serde_json::{Map, Value, json};

use super::ids;
use crate::db::Database;
use crate::threads::thread::{self, iso};

/// One domain event (`OrchestrationV2DomainEvent`) and what its row records beside the payload.
#[derive(Debug, Clone, Default)]
pub struct Domain {
    pub kind: &'static str,
    pub thread_id: String,
    pub run_id: Option<String>,
    pub node_id: Option<String>,
    pub driver: Option<String>,
    pub provider_instance_id: Option<String>,
    pub occurred_at: String,
    pub payload: Map<String, Value>,
}

/// The `event_command_id` of an event a command commits whose id names no command, as
/// upstream's `makeSystemEvent` writes one: the marker a delegated task's cancel commits with the
/// child's Stop.
pub const SYSTEM_EVENT: &str = "";

/// Who wrote a set of events, which their ids and rows name.
#[derive(Debug, Clone, Copy, Default)]
pub struct Writer<'a> {
    /// The command whose events these are: `command_id` and `correlation_id`.
    pub command_id: Option<&'a str>,
    /// The command the event's id names when it is not `command_id`: one upstream derives for
    /// a side chat its parent's command cascades to. [`SYSTEM_EVENT`] names none.
    pub event_command_id: Option<&'a str>,
    /// The provider session whose events these are, which only the event id names.
    pub provider_session_id: Option<&'a str>,
}

/// The `updatedAt` bumps a provider batch writes once, before it commits.
pub type Touches = HashMap<String, String>;

/// The thread events: they write the thread row themselves and move no `updatedAt`.
const THREAD_EVENTS: &[&str] = &[
    "thread.created",
    "thread.archived",
    "thread.unarchived",
    "thread.deleted",
    "thread.settled",
    "thread.unsettled",
    "thread.snoozed",
    "thread.unsnoozed",
    "thread.auto-settle-set",
    "thread.pinned",
    "thread.unpinned",
    "thread.pin-reordered",
    "thread.active-reordered",
    "thread.tags-updated",
    "thread.tool-overrides-updated",
    "thread.visited",
    "thread.visit-recorded",
    "thread.marked-unread",
    "thread.metadata-updated",
    "thread.pull-request-synced",
    "thread.issue-synced",
    "thread.pull-request-link-updated",
    "thread.runtime-mode-updated",
    "thread.interaction-mode-updated",
    "thread.model-selection-updated",
    "thread.provider-switched",
    "thread.guest-share-updated",
];

pub fn is_thread_event(kind: &str) -> bool {
    THREAD_EVENTS.contains(&kind)
}

fn text<'a>(payload: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    payload.get(key).and_then(Value::as_str)
}

fn int(payload: &Map<String, Value>, key: &str) -> Option<i64> {
    payload.get(key).and_then(Value::as_i64)
}

/// `metadataForV2Event`: the envelope fields that are set, in this order.
fn metadata(event: &Domain) -> String {
    let mut metadata = Map::new();
    for (key, value) in [
        ("runId", &event.run_id),
        ("nodeId", &event.node_id),
        ("driver", &event.driver),
        ("providerInstanceId", &event.provider_instance_id),
    ] {
        if let Some(value) = value {
            metadata.insert(key.into(), json!(value));
        }
    }
    Value::Object(metadata).to_string()
}

/// `normalizeEvents`: gives each turn item of `events` its position in the thread, a run's items
/// in that run's range (`ordinal * 1,000,000` up), as `TurnItemPositionStore.normalize` does.
pub fn normalize(transaction: &Transaction<'_>, events: &mut [Domain]) -> rusqlite::Result<()> {
    let run_ordinals: HashMap<String, i64> = events
        .iter()
        .filter(|event| matches!(event.kind, "run.created" | "run.updated"))
        .filter_map(|event| {
            Some((
                text(&event.payload, "id")?.to_owned(),
                int(&event.payload, "ordinal")?,
            ))
        })
        .collect();
    for event in events
        .iter_mut()
        .filter(|event| event.kind == "turn-item.updated")
    {
        let run_id = text(&event.payload, "runId").map(str::to_owned);
        let ordinal = allocate(
            transaction,
            &event.thread_id,
            text(&event.payload, "id").unwrap_or_default(),
            run_id.as_deref(),
            run_id
                .as_ref()
                .and_then(|run| run_ordinals.get(run))
                .copied(),
            text(&event.payload, "status") == Some("pending"),
        )?;
        event.payload.insert("ordinal".into(), json!(ordinal));
    }
    Ok(())
}

/// `TurnItemPositionStore.allocate` with `placement: "append"`.
pub fn allocate(
    transaction: &Transaction<'_>,
    thread_id: &str,
    turn_item_id: &str,
    run_id: Option<&str>,
    run_ordinal: Option<i64>,
    keep_existing: bool,
) -> rusqlite::Result<i64> {
    let existing: Option<i64> = transaction
        .prepare_cached(
            "SELECT ordinal FROM orchestration_v2_turn_item_positions \
             WHERE thread_id = ?1 AND turn_item_id = ?2 LIMIT 1",
        )?
        .query_row(params![thread_id, turn_item_id], |row| row.get(0))
        .optional()?;
    let run_ordinal = match (run_id, run_ordinal) {
        (None, _) => None,
        (Some(_), Some(ordinal)) => Some(ordinal),
        (Some(run_id), None) => transaction
            .prepare_cached(
                "SELECT ordinal FROM orchestration_v2_projection_runs \
                 WHERE thread_id = ?1 AND run_id = ?2 LIMIT 1",
            )?
            .query_row(params![thread_id, run_id], |row| row.get(0))
            .optional()?,
    };
    let lower = run_ordinal.map_or(0, |ordinal| ordinal * 1_000_000);
    let upper = run_ordinal.map_or(999_999, |_| lower + 999_999);
    match existing {
        Some(current)
            if keep_existing || run_ordinal.is_none() || (lower..=upper).contains(&current) =>
        {
            return Ok(current);
        }
        Some(_) => {
            transaction
                .prepare_cached(
                    "UPDATE orchestration_v2_turn_item_positions SET ordinal = ( \
                     SELECT COALESCE(MAX(ordinal), ?3) + 1 FROM orchestration_v2_turn_item_positions \
                     WHERE thread_id = ?1 AND ordinal >= ?3 AND ordinal <= ?4) \
                     WHERE thread_id = ?1 AND turn_item_id = ?2",
                )?
                .execute(params![thread_id, turn_item_id, lower, upper])?;
        }
        None => {
            transaction
                .prepare_cached(
                    "INSERT INTO orchestration_v2_turn_item_positions (thread_id, turn_item_id, ordinal) \
                     SELECT ?1, ?2, COALESCE(MAX(ordinal), ?3) + 1 \
                     FROM orchestration_v2_turn_item_positions \
                     WHERE thread_id = ?1 AND ordinal >= ?3 AND ordinal <= ?4 \
                     ON CONFLICT(thread_id, turn_item_id) DO NOTHING",
                )?
                .execute(params![thread_id, turn_item_id, lower, upper])?;
        }
    }
    transaction
        .prepare_cached(
            "SELECT ordinal FROM orchestration_v2_turn_item_positions \
             WHERE thread_id = ?1 AND turn_item_id = ?2 LIMIT 1",
        )?
        .query_row(params![thread_id, turn_item_id], |row| row.get(0))
}

/// `TurnItemPositionStore.allocate` with `placement: "run_start"`: the run's first slot while
/// none of its items took it, else after its last item.
pub fn allocate_run_start(
    transaction: &Transaction<'_>,
    thread_id: &str,
    turn_item_id: &str,
    run_ordinal: i64,
) -> rusqlite::Result<i64> {
    let lower = run_ordinal * 1_000_000;
    let upper = lower + 999_999;
    transaction
        .prepare_cached(
            "INSERT INTO orchestration_v2_turn_item_positions (thread_id, turn_item_id, ordinal) \
             SELECT ?1, ?2, CASE WHEN COALESCE(MIN(ordinal), ?4) > ?3 THEN ?3 ELSE MAX(ordinal) + 1 END \
             FROM orchestration_v2_turn_item_positions \
             WHERE thread_id = ?1 AND ordinal >= ?3 AND ordinal <= ?4 \
             ON CONFLICT(thread_id, turn_item_id) DO NOTHING",
        )?
        .execute(params![thread_id, turn_item_id, lower, upper])?;
    transaction
        .prepare_cached(
            "SELECT ordinal FROM orchestration_v2_turn_item_positions \
             WHERE thread_id = ?1 AND turn_item_id = ?2 LIMIT 1",
        )?
        .query_row(params![thread_id, turn_item_id], |row| row.get(0))
}

/// Appends one event, projects it and moves its thread's `updatedAt`. Returns its sequence.
/// `touches` defers the move to the end of a provider batch.
pub fn store(
    transaction: &Transaction<'_>,
    event: &Domain,
    writer: Writer<'_>,
    touches: Option<&mut Touches>,
) -> rusqlite::Result<i64> {
    let sequence = append(transaction, event, writer)?;
    apply(transaction, event, touches)?;
    Ok(sequence)
}

/// `promptHints`: the sequence of the last event that stored each subagent's prompt in full, by
/// event type and subagent, most recently used last, for each database file. Upstream keeps one
/// map in its event store, which a server starts empty ([`forget_prompt_hints`]); one map for
/// the process would point a server opened after another at the first one's sequences.
static PROMPT_HINTS: LazyLock<Mutex<HashMap<String, Map<String, Value>>>> =
    LazyLock::new(Mutex::default);
const MAX_PROMPT_HINTS: usize = 4096;
static REPORTED_PROMPT_POISON: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

fn prompt_hints() -> Option<std::sync::MutexGuard<'static, HashMap<String, Map<String, Value>>>> {
    match PROMPT_HINTS.lock() {
        Ok(hints) => Some(hints),
        Err(_) => {
            if !REPORTED_PROMPT_POISON.swap(true, std::sync::atomic::Ordering::Relaxed) {
                tracing::warn!("the prompt hint cache is poisoned; storing prompts in full");
            }
            None
        }
    }
}

/// The database file a connection's prompt hints are kept under.
fn hints_file(connection: &rusqlite::Connection) -> String {
    connection.path().unwrap_or_default().to_owned()
}

/// Starts `db`'s prompt hints empty, as a server's event store does when it starts.
pub fn forget_prompt_hints(db: &Database) {
    let file = db.read::<_, rusqlite::Error>(|transaction| Ok(hints_file(transaction)));
    if let Ok(file) = file
        && let Some(mut hints) = prompt_hints()
    {
        hints.remove(&file);
    }
}

/// The key an event's subagent prompt is kept under, for a subagent or its turn item.
fn prompt_key(event: &Domain) -> Option<(String, &str)> {
    let subagent = event.kind == "subagent.updated"
        || (event.kind == "turn-item.updated" && text(&event.payload, "type") == Some("subagent"));
    if !subagent {
        return None;
    }
    Some((
        format!(
            "{}:{}",
            event.kind,
            text(&event.payload, "id").unwrap_or_default()
        ),
        text(&event.payload, "prompt").unwrap_or_default(),
    ))
}

/// `appendAgentEvents` for one event. Returns its sequence. A subagent's prompt repeated since
/// the last event that stored it in full is stored as a reference to that event
/// (`promptSequence`), which reads put back.
pub fn append(
    transaction: &Transaction<'_>,
    event: &Domain,
    writer: Writer<'_>,
) -> rusqlite::Result<i64> {
    let prompt = prompt_key(event);
    let file = prompt.as_ref().map(|_| hints_file(transaction));
    let hint = prompt
        .as_ref()
        .zip(file.as_ref())
        .and_then(|((key, _), file)| {
            prompt_hints()?
                .get(file)
                .and_then(|hints| hints.get(key))
                .and_then(Value::as_i64)
        });
    let (sequence, full): (i64, bool) = transaction
        .prepare_cached(
            "INSERT INTO orchestration_events (event_id, aggregate_kind, stream_id, stream_version, \
             event_type, occurred_at, command_id, causation_event_id, correlation_id, actor_kind, \
             payload_json, metadata_json, application_event_version) \
             VALUES (?1, 'thread', ?2, COALESCE((SELECT MAX(stream_version) + 1 \
             FROM orchestration_events WHERE aggregate_kind = 'thread' AND stream_id = ?2), 0), \
             ?3, ?4, ?5, NULL, ?5, 'server', \
             CASE WHEN ?8 IS NOT NULL AND EXISTS (SELECT 1 FROM orchestration_events \
               WHERE sequence = ?8 AND json_type(payload_json, '$.promptSequence') IS NULL \
                 AND json_extract(payload_json, '$.prompt') = ?9) \
             THEN json_set(?6, '$.prompt', '', '$.promptSequence', CAST(?8 AS INTEGER)) \
             ELSE ?6 END, ?7, 2) \
             RETURNING sequence, json_type(payload_json, '$.promptSequence') IS NULL",
        )?
        .query_row(
            params![
                ids::event(
                    &event.thread_id,
                    writer
                        .event_command_id
                        .or(writer.command_id)
                        .filter(|id| *id != SYSTEM_EVENT),
                    writer.provider_session_id,
                ),
                event.thread_id,
                event.kind,
                event.occurred_at,
                writer.command_id,
                Value::Object(event.payload.clone()).to_string(),
                metadata(event),
                hint,
                prompt.as_ref().map(|(_, prompt)| *prompt),
            ],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
    if let Some(((key, _), file)) = prompt.zip(file)
        && let Some(mut files) = prompt_hints()
    {
        let hints = files.entry(file).or_default();
        hints.shift_remove(&key);
        let anchor = match hint {
            Some(hint) if !full => hint,
            _ => sequence,
        };
        hints.insert(key, json!(anchor));
        if hints.len() > MAX_PROMPT_HINTS
            && let Some(oldest) = hints.keys().next().cloned()
        {
            hints.shift_remove(&oldest);
        }
    }
    Ok(sequence)
}

/// `writeThreadTouches`.
pub fn write_touches(transaction: &Transaction<'_>, touches: &Touches) -> rusqlite::Result<()> {
    for (thread_id, updated_at) in touches {
        touch(transaction, thread_id, updated_at)?;
    }
    Ok(())
}

fn touch(transaction: &Transaction<'_>, thread_id: &str, updated_at: &str) -> rusqlite::Result<()> {
    transaction
        .prepare_cached(
            "UPDATE orchestration_v2_projection_threads SET updated_at = ?2, \
             payload_json = json_set(payload_json, '$.updatedAt', ?2) WHERE thread_id = ?1",
        )?
        .execute(params![thread_id, updated_at])?;
    Ok(())
}

/// `recordProjectedSequence`.
pub fn record_projected_sequence(
    transaction: &Transaction<'_>,
    sequence: i64,
) -> rusqlite::Result<()> {
    transaction
        .prepare_cached(
            "INSERT INTO orchestration_v2_projection_metadata \
             (projection_name, schema_version, last_sequence, updated_at) \
             VALUES ('thread-projections', ?1, ?2, ?3) \
             ON CONFLICT(projection_name) DO UPDATE SET \
             schema_version = excluded.schema_version, \
             last_sequence = excluded.last_sequence, updated_at = excluded.updated_at",
        )?
        .execute(params![
            tern_server_projection::shell::SCHEMA_VERSION,
            sequence,
            iso(jiff::Timestamp::now().as_millisecond())
        ])?;
    Ok(())
}

/// `isQueuedProviderThreadPlaceholder`.
fn queued_placeholder(payload: &Map<String, Value>) -> bool {
    text(payload, "status") == Some("not_loaded")
        && payload.get("firstRunOrdinal").is_none_or(Value::is_null)
        && payload.get("nativeThreadRef").is_none_or(Value::is_null)
        && payload.get("providerSessionId").is_none_or(Value::is_null)
}

/// `ProjectionStore.apply` for the events a turn writes, then the thread's `updatedAt`.
pub fn apply(
    transaction: &Transaction<'_>,
    event: &Domain,
    mut touches: Option<&mut Touches>,
) -> rusqlite::Result<()> {
    let payload = &event.payload;
    let json = Value::Object(payload.clone()).to_string();
    // These rewrite the thread row from what they read, so a deferred bump lands first.
    let rewritten = if event.kind.starts_with("thread.") {
        Some(event.thread_id.as_str())
    } else if event.kind == "provider-thread.updated" {
        text(payload, "appThreadId")
    } else {
        None
    };
    if let (Some(touches), Some(thread_id)) = (touches.as_deref_mut(), rewritten)
        && let Some(updated_at) = touches.remove(thread_id)
    {
        touch(transaction, thread_id, &updated_at)?;
    }
    match event.kind {
        kind if is_thread_event(kind) => {
            thread::write(transaction, payload)?;
            if kind == "thread.created" {
                thread::record_fork_runs(transaction, payload)?;
            }
        }
        "run.created" | "run.updated" => {
            let keep = |payload: &str, path: &str| {
                format!(
                    "CASE WHEN json_type(excluded.payload_json, '{path}') IS NULL \
                     AND json_type(orchestration_v2_projection_runs.payload_json, '{path}') IS NOT NULL \
                     THEN json_set({payload}, '{path}', orchestration_v2_projection_runs.payload_json -> '{path}') \
                     ELSE {payload} END"
                )
            };
            let kept = keep(
                &keep(
                    &keep("excluded.payload_json", "$.delegatedCompletion"),
                    "$.restartCancelledBackgroundWork",
                ),
                "$.explicitQueue",
            );
            let sql = format!(
                "INSERT INTO orchestration_v2_projection_runs (run_id, thread_id, ordinal, provider, \
                 provider_instance_id, provider_thread_id, status, requested_at, completed_at, payload_json) \
                 VALUES (?1, ?2, ?3, ?4, ?4, ?5, ?6, ?7, ?8, ?9) \
                 ON CONFLICT(run_id) DO UPDATE SET thread_id = excluded.thread_id, \
                 ordinal = excluded.ordinal, provider = excluded.provider, \
                 provider_instance_id = excluded.provider_instance_id, \
                 provider_thread_id = excluded.provider_thread_id, status = excluded.status, \
                 requested_at = excluded.requested_at, completed_at = excluded.completed_at, \
                 payload_json = CASE WHEN json_type(orchestration_v2_projection_runs.payload_json, '$.output') IS NOT NULL \
                 THEN json_set({kept}, '$.output', json_extract(orchestration_v2_projection_runs.payload_json, '$.output')) \
                 ELSE {kept} END"
            );
            transaction.prepare_cached(&sql)?.execute(params![
                text(payload, "id"),
                text(payload, "threadId"),
                int(payload, "ordinal"),
                text(payload, "providerInstanceId"),
                text(payload, "providerThreadId"),
                text(payload, "status"),
                text(payload, "requestedAt"),
                text(payload, "completedAt"),
                json,
            ])?;
        }
        "run.background-work-cancelled" => {
            // Only this field changes, so a concurrent lifecycle write is never regressed.
            transaction
                .prepare_cached(
                    "UPDATE orchestration_v2_projection_runs SET payload_json = json_set(\
                     payload_json, '$.restartCancelledBackgroundWork', json(?3)) \
                     WHERE run_id = ?1 AND thread_id = ?2",
                )?
                .execute(params![
                    text(payload, "runId"),
                    event.thread_id,
                    payload
                        .get("restartCancelledBackgroundWork")
                        .cloned()
                        .unwrap_or_else(|| Value::Array(Vec::new()))
                        .to_string(),
                ])?;
        }
        "run-attempt.created" | "run-attempt.updated" => {
            transaction
                .prepare_cached(
                    "INSERT INTO orchestration_v2_projection_run_attempts (attempt_id, thread_id, run_id, \
                     attempt_ordinal, root_node_id, provider, provider_instance_id, provider_thread_id, \
                     provider_turn_id, status, payload_json) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6, ?7, ?8, ?9, ?10) \
                     ON CONFLICT(attempt_id) DO UPDATE SET thread_id = excluded.thread_id, \
                     run_id = excluded.run_id, attempt_ordinal = excluded.attempt_ordinal, \
                     root_node_id = excluded.root_node_id, provider = excluded.provider, \
                     provider_instance_id = excluded.provider_instance_id, \
                     provider_thread_id = excluded.provider_thread_id, \
                     provider_turn_id = excluded.provider_turn_id, status = excluded.status, \
                     payload_json = excluded.payload_json",
                )?
                .execute(params![
                    text(payload, "id"),
                    event.thread_id,
                    text(payload, "runId"),
                    int(payload, "attemptOrdinal"),
                    text(payload, "rootNodeId"),
                    text(payload, "providerInstanceId"),
                    text(payload, "providerThreadId"),
                    text(payload, "providerTurnId"),
                    text(payload, "status"),
                    json,
                ])?;
        }
        "node.updated" => {
            transaction
                .prepare_cached(
                    "INSERT INTO orchestration_v2_projection_nodes (node_id, thread_id, run_id, \
                     parent_node_id, root_node_id, kind, status, provider_thread_id, provider_turn_id, \
                     started_at, completed_at, payload_json) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12) \
                     ON CONFLICT(node_id) DO UPDATE SET thread_id = excluded.thread_id, \
                     run_id = excluded.run_id, parent_node_id = excluded.parent_node_id, \
                     root_node_id = excluded.root_node_id, kind = excluded.kind, \
                     status = excluded.status, provider_thread_id = excluded.provider_thread_id, \
                     provider_turn_id = excluded.provider_turn_id, started_at = excluded.started_at, \
                     completed_at = excluded.completed_at, payload_json = excluded.payload_json",
                )?
                .execute(params![
                    text(payload, "id"),
                    text(payload, "threadId"),
                    text(payload, "runId"),
                    text(payload, "parentNodeId"),
                    text(payload, "rootNodeId"),
                    text(payload, "kind"),
                    text(payload, "status"),
                    text(payload, "providerThreadId"),
                    text(payload, "providerTurnId"),
                    text(payload, "startedAt"),
                    text(payload, "completedAt"),
                    json,
                ])?;
        }
        "provider-session.attached" | "provider-session.updated" => {
            transaction
                .prepare_cached(
                    "INSERT INTO orchestration_v2_projection_provider_sessions (provider_session_id, \
                     thread_id, provider, driver, provider_instance_id, status, updated_at, payload_json) \
                     VALUES (?1, ?2, ?3, ?4, ?3, ?5, ?6, ?7) \
                     ON CONFLICT(provider_session_id) DO UPDATE SET thread_id = excluded.thread_id, \
                     provider = excluded.provider, driver = excluded.driver, \
                     provider_instance_id = excluded.provider_instance_id, status = excluded.status, \
                     updated_at = excluded.updated_at, payload_json = excluded.payload_json",
                )?
                .execute(params![
                    text(payload, "id"),
                    event.thread_id,
                    text(payload, "providerInstanceId"),
                    text(payload, "driver"),
                    text(payload, "status"),
                    text(payload, "updatedAt"),
                    Value::Object(super::schemas::provider_session(payload)).to_string(),
                ])?;
            if event.kind == "provider-session.attached" {
                transaction
                    .prepare_cached(
                        "INSERT OR IGNORE INTO orchestration_v2_projection_provider_session_bindings \
                         (provider_session_id, thread_id) VALUES (?1, ?2)",
                    )?
                    .execute(params![text(payload, "id"), event.thread_id])?;
            }
        }
        "provider-session.detached" => {
            transaction
                .prepare_cached(
                    "DELETE FROM orchestration_v2_projection_provider_session_bindings \
                     WHERE provider_session_id = ?1 AND thread_id = ?2",
                )?
                .execute(params![text(payload, "providerSessionId"), event.thread_id])?;
        }
        "provider-thread.updated" => {
            let attributed =
                attribute_pending_tasks(transaction, payload, event.run_id.as_deref())?;
            let payload = attributed.as_ref().unwrap_or(payload);
            // The row holds the payload as upstream decodes the stored event, with its defaults.
            let decoded = super::schemas::provider_thread(payload).map_or_else(
                || Value::Object(payload.clone()).to_string(),
                |decoded| Value::Object(decoded).to_string(),
            );
            transaction
                .prepare_cached(
                    "INSERT INTO orchestration_v2_projection_provider_threads (provider_thread_id, \
                     thread_id, owner_node_id, provider, driver, provider_instance_id, \
                     provider_session_id, status, first_run_ordinal, last_run_ordinal, updated_at, \
                     payload_json) VALUES (?1, ?2, ?3, ?4, ?5, ?4, ?6, ?7, ?8, ?9, ?10, ?11) \
                     ON CONFLICT(provider_thread_id) DO UPDATE SET thread_id = excluded.thread_id, \
                     owner_node_id = excluded.owner_node_id, provider = excluded.provider, \
                     driver = excluded.driver, provider_instance_id = excluded.provider_instance_id, \
                     provider_session_id = excluded.provider_session_id, status = excluded.status, \
                     first_run_ordinal = excluded.first_run_ordinal, \
                     last_run_ordinal = excluded.last_run_ordinal, updated_at = excluded.updated_at, \
                     payload_json = excluded.payload_json",
                )?
                .execute(params![
                    text(payload, "id"),
                    text(payload, "appThreadId"),
                    text(payload, "ownerNodeId"),
                    text(payload, "providerInstanceId"),
                    text(payload, "driver"),
                    text(payload, "providerSessionId"),
                    text(payload, "status"),
                    int(payload, "firstRunOrdinal"),
                    int(payload, "lastRunOrdinal"),
                    text(payload, "updatedAt"),
                    decoded,
                ])?;
            if let Some(app_thread) = text(payload, "appThreadId")
                && !queued_placeholder(payload)
                && let Some(Ok(mut stored)) = thread::read(transaction, app_thread)?
            {
                stored.set("activeProviderThreadId", payload["id"].clone());
                stored.set("updatedAt", payload["updatedAt"].clone());
                if let Ok(encoded) = stored.encode() {
                    transaction
                        .prepare_cached(
                            "UPDATE orchestration_v2_projection_threads SET \
                             active_provider_thread_id = ?2, updated_at = ?3, payload_json = ?4 \
                             WHERE thread_id = ?1",
                        )?
                        .execute(params![
                            app_thread,
                            text(payload, "id"),
                            text(&encoded, "updatedAt"),
                            Value::Object(encoded.clone()).to_string(),
                        ])?;
                }
            }
        }
        "provider-turn.updated" => {
            let kept = kept_token_usage(transaction, payload)?;
            let json = kept.map_or(json, |kept| Value::Object(kept).to_string());
            transaction
                .prepare_cached(
                    "INSERT INTO orchestration_v2_projection_provider_turns (provider_turn_id, \
                     thread_id, provider_thread_id, node_id, run_attempt_id, ordinal, status, \
                     started_at, completed_at, payload_json) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10) \
                     ON CONFLICT(provider_turn_id) DO UPDATE SET thread_id = excluded.thread_id, \
                     provider_thread_id = excluded.provider_thread_id, node_id = excluded.node_id, \
                     run_attempt_id = excluded.run_attempt_id, ordinal = excluded.ordinal, \
                     status = excluded.status, started_at = excluded.started_at, \
                     completed_at = excluded.completed_at, payload_json = excluded.payload_json",
                )?
                .execute(params![
                    text(payload, "id"),
                    event.thread_id,
                    text(payload, "providerThreadId"),
                    text(payload, "nodeId"),
                    text(payload, "runAttemptId"),
                    int(payload, "ordinal"),
                    text(payload, "status"),
                    text(payload, "startedAt"),
                    text(payload, "completedAt"),
                    json,
                ])?;
        }
        "message.updated" => {
            transaction
                .prepare_cached(
                    "INSERT INTO orchestration_v2_projection_messages (message_id, thread_id, run_id, \
                     node_id, role, streaming, created_at, updated_at, payload_json, search_text) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10) \
                     ON CONFLICT(message_id) DO UPDATE SET thread_id = excluded.thread_id, \
                     run_id = excluded.run_id, node_id = excluded.node_id, role = excluded.role, \
                     streaming = excluded.streaming, created_at = excluded.created_at, \
                     updated_at = excluded.updated_at, payload_json = excluded.payload_json, \
                     search_text = excluded.search_text",
                )?
                .execute(params![
                    text(payload, "id"),
                    text(payload, "threadId"),
                    text(payload, "runId"),
                    text(payload, "nodeId"),
                    text(payload, "role"),
                    payload.get("streaming").and_then(Value::as_bool).unwrap_or(false),
                    text(payload, "createdAt"),
                    text(payload, "updatedAt"),
                    json,
                    crate::legacy::readable_search_text(text(payload, "text").unwrap_or_default()),
                ])?;
        }
        "plan.updated" => {
            transaction
                .prepare_cached(
                    "INSERT INTO orchestration_v2_projection_plans (plan_id, thread_id, run_id, node_id, \
                     kind, status, payload_json) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7) \
                     ON CONFLICT(plan_id) DO UPDATE SET thread_id = excluded.thread_id, \
                     run_id = excluded.run_id, node_id = excluded.node_id, kind = excluded.kind, \
                     status = excluded.status, payload_json = excluded.payload_json",
                )?
                .execute(params![
                    text(payload, "id"),
                    text(payload, "threadId"),
                    text(payload, "runId"),
                    text(payload, "nodeId"),
                    text(payload, "kind"),
                    text(payload, "status"),
                    json,
                ])?;
        }
        "turn-item.updated" => {
            let inline = text(payload, "type") == Some("dynamic_tool") && inline_work_output(&json);
            transaction
                .prepare_cached(
                    "INSERT INTO orchestration_v2_projection_turn_items (turn_item_id, thread_id, run_id, \
                     node_id, provider_thread_id, provider_turn_id, parent_item_id, ordinal, type, status, \
                     updated_at, payload_json, inline_work_output) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13) \
                     ON CONFLICT(turn_item_id) DO UPDATE SET thread_id = excluded.thread_id, \
                     run_id = excluded.run_id, node_id = excluded.node_id, \
                     provider_thread_id = excluded.provider_thread_id, \
                     provider_turn_id = excluded.provider_turn_id, \
                     parent_item_id = excluded.parent_item_id, ordinal = excluded.ordinal, \
                     type = excluded.type, status = excluded.status, updated_at = excluded.updated_at, \
                     payload_json = excluded.payload_json, \
                     inline_work_output = excluded.inline_work_output",
                )?
                .execute(params![
                    text(payload, "id"),
                    text(payload, "threadId"),
                    text(payload, "runId"),
                    text(payload, "nodeId"),
                    text(payload, "providerThreadId"),
                    text(payload, "providerTurnId"),
                    text(payload, "parentItemId"),
                    int(payload, "ordinal"),
                    text(payload, "type"),
                    text(payload, "status"),
                    text(payload, "updatedAt"),
                    json,
                    inline,
                ])?;
        }
        "runtime-request.updated" => {
            transaction
                .prepare_cached(
                    "INSERT INTO orchestration_v2_projection_runtime_requests (runtime_request_id, \
                     thread_id, node_id, provider_turn_id, kind, status, created_at, resolved_at, \
                     payload_json) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9) \
                     ON CONFLICT(runtime_request_id) DO UPDATE SET thread_id = excluded.thread_id, \
                     node_id = excluded.node_id, provider_turn_id = excluded.provider_turn_id, \
                     kind = excluded.kind, status = excluded.status, created_at = excluded.created_at, \
                     resolved_at = excluded.resolved_at, payload_json = excluded.payload_json",
                )?
                .execute(params![
                    text(payload, "id"),
                    event.thread_id,
                    text(payload, "nodeId"),
                    text(payload, "providerTurnId"),
                    text(payload, "kind"),
                    text(payload, "status"),
                    text(payload, "createdAt"),
                    text(payload, "resolvedAt"),
                    json,
                ])?;
        }
        "checkpoint-scope.created" => {
            transaction
                .prepare_cached(
                    "INSERT INTO orchestration_v2_projection_checkpoint_scopes (scope_id, thread_id, \
                     run_id, node_id, provider_thread_id, kind, ordinal_within_parent, \
                     advances_app_run_count, created_at, payload_json) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10) \
                     ON CONFLICT(scope_id) DO UPDATE SET thread_id = excluded.thread_id, \
                     run_id = excluded.run_id, node_id = excluded.node_id, \
                     provider_thread_id = excluded.provider_thread_id, kind = excluded.kind, \
                     ordinal_within_parent = excluded.ordinal_within_parent, \
                     advances_app_run_count = excluded.advances_app_run_count, \
                     created_at = excluded.created_at, payload_json = excluded.payload_json",
                )?
                .execute(params![
                    text(payload, "id"),
                    text(payload, "threadId"),
                    text(payload, "runId"),
                    text(payload, "nodeId"),
                    text(payload, "providerThreadId"),
                    text(payload, "kind"),
                    int(payload, "ordinalWithinParent"),
                    payload.get("advancesAppRunCount").and_then(Value::as_bool).unwrap_or(false),
                    text(payload, "createdAt"),
                    json,
                ])?;
        }
        // A delivery state the update leaves out keeps the stored one.
        "subagent.updated" => {
            transaction
                .prepare_cached(
                    "INSERT INTO orchestration_v2_projection_subagents (subagent_id, thread_id, \
                     run_id, parent_node_id, provider, driver, provider_instance_id, \
                     provider_thread_id, child_thread_id, origin, status, started_at, \
                     completed_at, updated_at, completion_delivery_state, payload_json) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?5, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15) \
                     ON CONFLICT(subagent_id) DO UPDATE SET thread_id = excluded.thread_id, \
                     run_id = excluded.run_id, parent_node_id = excluded.parent_node_id, \
                     provider = excluded.provider, driver = excluded.driver, \
                     provider_instance_id = excluded.provider_instance_id, \
                     provider_thread_id = excluded.provider_thread_id, \
                     child_thread_id = excluded.child_thread_id, origin = excluded.origin, \
                     status = excluded.status, started_at = excluded.started_at, \
                     completed_at = excluded.completed_at, updated_at = excluded.updated_at, \
                     completion_delivery_state = COALESCE(excluded.completion_delivery_state, \
                       orchestration_v2_projection_subagents.completion_delivery_state), \
                     payload_json = CASE \
                       WHEN json_type(excluded.payload_json, '$.completionDelivery') IS NULL \
                         AND json_type(orchestration_v2_projection_subagents.payload_json, \
                           '$.completionDelivery') IS NOT NULL \
                       THEN json_set(excluded.payload_json, '$.completionDelivery', \
                         json_extract(orchestration_v2_projection_subagents.payload_json, \
                           '$.completionDelivery')) \
                       ELSE excluded.payload_json END",
                )?
                .execute(params![
                    text(payload, "id"),
                    text(payload, "threadId"),
                    text(payload, "runId"),
                    text(payload, "parentNodeId"),
                    text(payload, "providerInstanceId"),
                    text(payload, "driver"),
                    text(payload, "providerThreadId"),
                    text(payload, "childThreadId"),
                    text(payload, "origin"),
                    text(payload, "status"),
                    text(payload, "startedAt"),
                    text(payload, "completedAt"),
                    text(payload, "updatedAt"),
                    payload
                        .get("completionDelivery")
                        .and_then(|delivery| delivery["state"].as_str()),
                    json,
                ])?;
        }
        // Upstream projects nothing of it but the thread's `updatedAt`.
        "checkpoint.rollback-requested" => {}
        "checkpoint.captured" => {
            transaction
                .prepare_cached(
                    "INSERT INTO orchestration_v2_projection_checkpoints (checkpoint_id, thread_id, \
                     scope_id, run_id, node_id, ordinal_within_scope, app_run_ordinal, status, \
                     captured_at, payload_json) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10) \
                     ON CONFLICT(checkpoint_id) DO UPDATE SET thread_id = excluded.thread_id, \
                     scope_id = excluded.scope_id, run_id = excluded.run_id, node_id = excluded.node_id, \
                     ordinal_within_scope = excluded.ordinal_within_scope, \
                     app_run_ordinal = excluded.app_run_ordinal, status = excluded.status, \
                     captured_at = excluded.captured_at, payload_json = excluded.payload_json",
                )?
                .execute(params![
                    text(payload, "id"),
                    text(payload, "threadId"),
                    text(payload, "scopeId"),
                    text(payload, "runId"),
                    text(payload, "nodeId"),
                    int(payload, "ordinalWithinScope"),
                    int(payload, "appRunOrdinal"),
                    text(payload, "status"),
                    text(payload, "capturedAt"),
                    json,
                ])?;
        }
        "context-handoff.updated" => {
            transaction
                .prepare_cached(
                    "INSERT INTO orchestration_v2_projection_context_handoffs (context_handoff_id, \
                     thread_id, target_run_id, to_provider_thread_id, strategy, status, updated_at, \
                     payload_json) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8) \
                     ON CONFLICT(context_handoff_id) DO UPDATE SET thread_id = excluded.thread_id, \
                     target_run_id = excluded.target_run_id, \
                     to_provider_thread_id = excluded.to_provider_thread_id, \
                     strategy = excluded.strategy, status = excluded.status, \
                     updated_at = excluded.updated_at, payload_json = excluded.payload_json",
                )?
                .execute(params![
                    text(payload, "id"),
                    text(payload, "threadId"),
                    text(payload, "targetRunId"),
                    text(payload, "toProviderThreadId"),
                    text(payload, "strategy"),
                    text(payload, "status"),
                    text(payload, "updatedAt"),
                    json,
                ])?;
        }
        "context-transfer.created" | "context-transfer.updated" => {
            transaction
                .prepare_cached(
                    "INSERT INTO orchestration_v2_projection_context_transfers (context_transfer_id, \
                     source_thread_id, target_thread_id, target_run_id, type, status, updated_at, \
                     payload_json) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8) \
                     ON CONFLICT(context_transfer_id) DO UPDATE SET \
                     source_thread_id = excluded.source_thread_id, \
                     target_thread_id = excluded.target_thread_id, \
                     target_run_id = excluded.target_run_id, type = excluded.type, \
                     status = excluded.status, updated_at = excluded.updated_at, \
                     payload_json = excluded.payload_json",
                )?
                .execute(params![
                    text(payload, "id"),
                    text(payload, "sourceThreadId"),
                    text(payload, "targetThreadId"),
                    text(payload, "targetRunId"),
                    text(payload, "type"),
                    text(payload, "status"),
                    text(payload, "updatedAt"),
                    json,
                ])?;
        }
        other => {
            // The turns own mode runs write none of the others; a new one is a porting bug.
            tracing::warn!(event = other, "an event own mode does not project");
        }
    }
    if !is_thread_event(event.kind) {
        match touches {
            Some(touches) => {
                touches.insert(event.thread_id.clone(), event.occurred_at.clone());
            }
            None => touch(transaction, &event.thread_id, &event.occurred_at)?,
        }
    }
    Ok(())
}

/// `isInlineWorkOutput`: dynamic tool output the client renders inline, so its work group never
/// defers. A tool name counts anywhere after the first `"toolName":"`.
fn inline_work_output(payload_json: &str) -> bool {
    #[expect(
        clippy::expect_used,
        reason = "the fixed pattern uses literal alternatives and a balanced noncapturing group"
    )]
    static INLINE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?i)htmlRender|(?:tern|t3)McpApp|"viewedImagePath"|sentMessage"#)
            .expect("a valid regex")
    });
    #[expect(clippy::expect_used, reason = "the fixed pattern is literal text")]
    static TOOL_NAME: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"(?i)"toolName":""#).expect("a valid regex"));
    #[expect(
        clippy::expect_used,
        reason = "the fixed pattern uses supported flags and a balanced noncapturing group"
    )]
    static INLINE_TOOL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?is)(?:delegate.task|send.to.user)""#).expect("a valid regex")
    });
    INLINE.is_match(payload_json)
        || TOOL_NAME
            .find(payload_json)
            .is_some_and(|found| INLINE_TOOL.is_match(&payload_json[found.end()..]))
}

/// `attributePendingBackgroundTasks`: adapters resend whole background task lists without runs,
/// so a task keeps the run it first appeared under, and a new one takes the event's run. `None`
/// when every task has its run.
fn attribute_pending_tasks(
    transaction: &Transaction<'_>,
    payload: &Map<String, Value>,
    run_id: Option<&str>,
) -> rusqlite::Result<Option<Map<String, Value>>> {
    let Some(tasks) = payload
        .get("pendingBackgroundTasks")
        .and_then(Value::as_array)
        .filter(|tasks| tasks.iter().any(|task| task.get("runId").is_none()))
    else {
        return Ok(None);
    };
    let previous: Option<String> = transaction
        .prepare_cached(
            "SELECT payload_json FROM orchestration_v2_projection_provider_threads \
             WHERE provider_thread_id = ?1 LIMIT 1",
        )?
        .query_row([text(payload, "id")], |row| row.get(0))
        .optional()?;
    let known: HashMap<String, Option<Value>> = previous
        .and_then(|json| serde_json::from_str::<Value>(&json).ok())
        .and_then(|thread| thread.get("pendingBackgroundTasks").cloned())
        .and_then(|tasks| match tasks {
            Value::Array(tasks) => Some(tasks),
            _ => None,
        })
        .unwrap_or_default()
        .into_iter()
        .filter_map(|task| {
            let id = task.get("taskId")?.as_str()?.to_owned();
            Some((id, task.get("runId").cloned()))
        })
        .collect();
    let tasks = tasks
        .iter()
        .map(|task| {
            let Some(fields) = task.as_object().filter(|task| !task.contains_key("runId")) else {
                return task.clone();
            };
            let owner = match fields
                .get("taskId")
                .and_then(Value::as_str)
                .and_then(|id| known.get(id))
            {
                Some(known) => known.clone(),
                None => run_id.map(|run| json!(run)),
            };
            owner.map_or_else(
                || task.clone(),
                |owner| Value::Object(with_run(fields, owner)),
            )
        })
        .collect();
    let mut attributed = payload.clone();
    attributed.insert("pendingBackgroundTasks".to_owned(), Value::Array(tasks));
    Ok(Some(attributed))
}

/// A background task with `runId` where `OrchestrationV2PendingBackgroundTask` encodes it:
/// after `nativeItemId`, before `awaited` and the kind's fields.
fn with_run(task: &Map<String, Value>, run_id: Value) -> Map<String, Value> {
    const AFTER: &[&str] = &["awaited", "kind", "providerInstanceId", "childThreadId"];
    let mut out = Map::new();
    let mut run_id = Some(run_id);
    for (key, value) in task {
        if AFTER.contains(&key.as_str())
            && let Some(run_id) = run_id.take()
        {
            out.insert("runId".to_owned(), run_id);
        }
        out.insert(key.clone(), value.clone());
    }
    if let Some(run_id) = run_id {
        out.insert("runId".to_owned(), run_id);
    }
    out
}

/// `upsertProviderTurn`: a provider turn update without `tokenUsage` keeps the usage its row
/// has, where `OrchestrationV2ProviderTurn` encodes it (after `completedAt`). `None` when the
/// update carries its own or the row has none.
fn kept_token_usage(
    transaction: &Transaction<'_>,
    payload: &Map<String, Value>,
) -> rusqlite::Result<Option<Map<String, Value>>> {
    if payload.contains_key("tokenUsage") {
        return Ok(None);
    }
    let usage: Option<String> = transaction
        .prepare_cached(
            "SELECT json_extract(payload_json, '$.tokenUsage') \
             FROM orchestration_v2_projection_provider_turns WHERE provider_turn_id = ?1 LIMIT 1",
        )?
        .query_row([text(payload, "id")], |row| row.get(0))
        .optional()?
        .flatten();
    let Some(usage) = usage.and_then(|json| serde_json::from_str::<Value>(&json).ok()) else {
        return Ok(None);
    };
    const AFTER: &[&str] = &["turnTokenUsage", "model", "promptDropped"];
    let mut out = Map::new();
    let mut usage = Some(usage);
    for (key, value) in payload {
        if AFTER.contains(&key.as_str())
            && let Some(usage) = usage.take()
        {
            out.insert("tokenUsage".to_owned(), usage);
        }
        out.insert(key.clone(), value.clone());
    }
    if let Some(usage) = usage {
        out.insert("tokenUsage".to_owned(), usage);
    }
    Ok(Some(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A subagent's turn item asking `prompt`.
    fn subagent(prompt: &str) -> Domain {
        let payload = json!({ "id": "turn-item:subagent", "type": "subagent", "prompt": prompt });
        Domain {
            kind: "turn-item.updated",
            thread_id: "t".to_owned(),
            occurred_at: "2026-12-06T00:00:00.000Z".to_owned(),
            payload: payload.as_object().unwrap().clone(),
            ..Domain::default()
        }
    }

    /// Appends `event` and returns whether its row borrows its prompt from another.
    fn borrows(db: &Database, event: &Domain) -> bool {
        db.write(|transaction| {
            let sequence = append(transaction, event, Writer::default())?;
            transaction.query_row(
                "SELECT json_type(payload_json, '$.promptSequence') IS 'integer' \
                 FROM orchestration_events WHERE sequence = ?1",
                [sequence],
                |row| row.get(0),
            )
        })
        .unwrap()
    }

    #[test]
    fn a_server_borrows_prompts_only_from_its_own_writes() {
        let first = tempfile::tempdir().unwrap();
        let db = Database::open(first.path()).unwrap();
        forget_prompt_hints(&db);
        assert!(!borrows(&db, &subagent("Survey")));
        assert!(borrows(&db, &subagent("Survey")));
        drop(db);

        // A copy of the database, as another server opens it in the same process.
        let second = tempfile::tempdir().unwrap();
        std::fs::copy(
            first.path().join(crate::db::FILE_NAME),
            second.path().join(crate::db::FILE_NAME),
        )
        .unwrap();
        let copy = Database::open(second.path()).unwrap();
        assert!(!borrows(&copy, &subagent("Survey")));

        // The first database opened again, as a restarted server's.
        let db = Database::open(first.path()).unwrap();
        forget_prompt_hints(&db);
        assert!(!borrows(&db, &subagent("Survey")));
        assert!(borrows(&db, &subagent("Survey")));
    }
}
