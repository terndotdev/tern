//! A thread's stored events as `subscribeThread` sends them: read from `orchestration_events`
//! as `OrchestrationEventStore` reads them (`readAgentEvents`, `getAgentReplayStats`,
//! `latestAgentSequence`, `prunedThroughSequence`), with prompts restored from their anchors.
//! What a row becomes on the wire, which live updates coalesce and the replay's size are
//! `tern-server-projection-model`'s `thread_events`.

use rusqlite::{OptionalExtension, Transaction};

use tern_server_projection_model::thread_events::event;
pub use tern_server_projection_model::thread_events::{
    Event, MAX_REPLAY_BYTES, MAX_REPLAY_EVENTS, coalesce, encoded_bytes,
};

/// `READ_PAGE_SIZE`.
const PAGE: i64 = 500;

/// The payload a stored row reads as: a subagent prompt stored once, at its anchor, put back.
const RESTORED_PAYLOAD: &str = "CASE
    WHEN orchestration_events.event_type IN ('subagent.updated', 'turn-item.updated')
      AND json_type(orchestration_events.payload_json, '$.promptSequence') = 'integer'
    THEN json_set(
      json_remove(orchestration_events.payload_json, '$.promptSequence'),
      '$.prompt',
      (SELECT json_extract(anchor.payload_json, '$.prompt')
       FROM orchestration_events AS anchor
       WHERE anchor.sequence = json_extract(orchestration_events.payload_json, '$.promptSequence'))
    )
    ELSE orchestration_events.payload_json
  END";

/// The thread's events after `after` through `through`, at most `limit` rows read, oldest
/// first, as `readAgentEvents` pages through them, and the last row's sequence, which a type
/// the replay skips still advances.
pub fn read(
    transaction: &Transaction<'_>,
    thread_id: &str,
    after: i64,
    through: i64,
    limit: i64,
) -> rusqlite::Result<(Vec<Event>, i64)> {
    let sql = format!(
        "SELECT sequence, event_id, stream_id, event_type, occurred_at,
        {RESTORED_PAYLOAD} AS payload_json, metadata_json
      FROM orchestration_events
      WHERE sequence > ?1
        AND sequence <= ?2
        AND (application_event_version = 2 AND aggregate_kind = 'thread')
        AND stream_id = ?3
      ORDER BY sequence ASC
      LIMIT ?4"
    );
    let mut statement = transaction.prepare_cached(&sql)?;
    let mut events = Vec::new();
    let mut cursor = after;
    let mut remaining = limit;
    while remaining > 0 {
        let page = remaining.min(PAGE);
        let rows: Vec<(i64, String, String, String, String, String, String)> = statement
            .query_map(rusqlite::params![cursor, through, thread_id, page], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                    row.get(6)?,
                ))
            })?
            .collect::<rusqlite::Result<_>>()?;
        let count = rows.len() as i64;
        let last = rows.last().map(|row| row.0);
        for (sequence, id, thread, kind, occurred_at, payload, metadata) in rows {
            events.extend(event(
                sequence,
                id,
                thread,
                kind,
                &occurred_at,
                &payload,
                &metadata,
            ));
        }
        remaining -= count;
        if let Some(last) = last {
            cursor = last;
        }
        match last {
            Some(last) if count == page && last < through => {}
            _ => break,
        }
    }
    Ok((events, cursor))
}

/// `latestAgentSequence` for one thread.
pub fn latest_sequence(transaction: &Transaction<'_>, thread_id: &str) -> rusqlite::Result<i64> {
    transaction
        .prepare_cached(
            "SELECT MAX(sequence) AS sequence
      FROM orchestration_events INDEXED BY idx_orchestration_events_agent_stream_sequence
      WHERE application_event_version = 2
        AND aggregate_kind = 'thread'
        AND stream_id = ?1",
        )?
        .query_row([thread_id], |row| row.get::<_, Option<i64>>(0))
        .map(Option::unwrap_or_default)
}

/// `prunedThroughSequence`.
pub fn pruned_through(transaction: &Transaction<'_>) -> rusqlite::Result<i64> {
    transaction
        .prepare_cached(
            "SELECT last_sequence FROM orchestration_v2_projection_metadata
    WHERE projection_name = 'event-log-pruned-through'",
        )?
        .query_row([], |row| row.get::<_, i64>(0))
        .optional()
        .map(Option::unwrap_or_default)
}

/// `getAgentReplayStats`.
pub struct ReplayStats {
    pub event_count: i64,
    pub raw_payload_bytes: i64,
    pub has_create_event: bool,
}

pub fn replay_stats(
    transaction: &Transaction<'_>,
    thread_id: &str,
    after: i64,
    through: i64,
) -> rusqlite::Result<ReplayStats> {
    let sql = format!(
        "SELECT
        COUNT(*) AS \"eventCount\",
        COALESCE(SUM(octet_length(payload_json)), 0) AS \"rawPayloadBytes\",
        COALESCE(MAX(event_type = 'thread.created'), 0) AS \"hasCreateEvent\"
      FROM (
        SELECT {RESTORED_PAYLOAD} AS payload_json, event_type
        FROM orchestration_events
        WHERE aggregate_kind = 'thread'
          AND stream_id = ?1
          AND application_event_version = 2
          AND sequence > ?2
          AND sequence <= ?3
        ORDER BY sequence ASC
        LIMIT ?4
      )"
    );
    transaction.prepare_cached(&sql)?.query_row(
        rusqlite::params![thread_id, after, through, MAX_REPLAY_EVENTS + 1],
        |row| {
            Ok(ReplayStats {
                event_count: row.get(0)?,
                raw_payload_bytes: row.get(1)?,
                has_create_event: row.get::<_, i64>(2)? != 0,
            })
        },
    )
}

/// Whether the thread has a shell, as `getThreadShell` finds one: a thread row not deleted.
pub fn has_shell(transaction: &Transaction<'_>, thread_id: &str) -> rusqlite::Result<bool> {
    transaction
        .prepare_cached(
            "SELECT 1 FROM orchestration_v2_projection_threads \
             WHERE thread_id = ?1 AND deleted_at IS NULL",
        )?
        .query_row([thread_id], |_| Ok(()))
        .optional()
        .map(|row| row.is_some())
}
