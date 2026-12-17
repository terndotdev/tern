//! The application events the shell stream follows, read from `orchestration_events` as
//! `OrchestrationEventStore` (`persistence/OrchestrationEventStore.ts`) reads them, keeping only
//! what the stream looks at.

use rusqlite::OptionalExtension;

use tern_server_store::Snapshot;

pub use tern_server_projection_model::shell::events::{Aggregate, Event};

/// `READ_PAGE_SIZE` and `Stream.groupedWithin(512, …)`: the events one read takes.
pub const PAGE: usize = 512;

/// The application events after `after` through `through`, oldest first, at most `PAGE`.
pub fn read(snapshot: &Snapshot<'_>, after: i64, through: i64) -> rusqlite::Result<Vec<Event>> {
    let mut statement = snapshot.prepare_cached(
        "SELECT
        sequence,
        aggregate_kind,
        stream_id,
        event_type,
        CASE WHEN event_type = 'thread.created'
          THEN json_extract(payload_json, '$.lineage.relationshipToParent') END,
        CASE WHEN event_type = 'turn-item.updated'
          THEN json_extract(payload_json, '$.type') END
      FROM orchestration_events INDEXED BY idx_orchestration_events_application_high_water
      WHERE sequence > ?1
        AND sequence <= ?2
        AND (
          aggregate_kind = 'project'
          OR (application_event_version = 2 AND aggregate_kind = 'thread')
        )
      ORDER BY sequence ASC
      LIMIT ?3",
    )?;
    statement
        .query_map(rusqlite::params![after, through, PAGE as i64], |row| {
            let kind: String = row.get(1)?;
            let id: String = row.get(2)?;
            Ok(Event {
                sequence: row.get(0)?,
                aggregate: if kind == "project" {
                    Aggregate::Project(id)
                } else {
                    Aggregate::Thread(id)
                },
                event_type: row.get(3)?,
                relationship: row
                    .get::<_, Option<rusqlite::types::Value>>(4)?
                    .and_then(text),
                item_type: row
                    .get::<_, Option<rusqlite::types::Value>>(5)?
                    .and_then(text),
            })
        })?
        .collect()
}

fn text(value: rusqlite::types::Value) -> Option<String> {
    match value {
        rusqlite::types::Value::Text(text) => Some(text),
        _ => None,
    }
}

/// `prunedThroughSequence`: replay from a cursor below it misses pruned events.
pub fn pruned_through(snapshot: &Snapshot<'_>) -> rusqlite::Result<i64> {
    snapshot
        .prepare_cached(
            "SELECT last_sequence FROM orchestration_v2_projection_metadata
    WHERE projection_name = 'event-log-pruned-through'",
        )?
        .query_row([], |row| row.get::<_, i64>(0))
        .optional()
        .map(Option::unwrap_or_default)
}

/// `getReplayStats`' `rawPayloadBytes`: the stored payload bytes a replay would read, with
/// subagent prompts restored as replay restores them.
pub fn replay_payload_bytes(
    snapshot: &Snapshot<'_>,
    after: i64,
    through: i64,
) -> rusqlite::Result<i64> {
    snapshot
        .prepare_cached(
            "SELECT
        COALESCE(SUM(octet_length(CASE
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
  END)), 0) AS \"rawPayloadBytes\"
      FROM orchestration_events INDEXED BY idx_orchestration_events_application_high_water
      WHERE sequence > ?1
        AND sequence <= ?2
        AND (
          aggregate_kind = 'project'
          OR (application_event_version = 2 AND aggregate_kind = 'thread')
        )",
        )?
        .query_row([after, through], |row| row.get(0))
}

/// `listActiveSubagentThreadIds`.
pub fn active_subagents(snapshot: &Snapshot<'_>) -> rusqlite::Result<Vec<String>> {
    snapshot
        .prepare_cached(
            "SELECT thread_id
        FROM orchestration_v2_projection_threads
        WHERE deleted_at IS NULL
          AND archived_at IS NULL
          AND json_extract(payload_json, '$.lineage.relationshipToParent') = 'subagent'",
        )?
        .query_map([], |row| row.get(0))?
        .collect()
}
