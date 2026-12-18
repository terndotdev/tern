//! The V1 transcript import in own mode (`docs/server-orchestration.md`, "The V1 transcript
//! import"), ported from `LegacyV1ThreadImporter.ensureTranscript` and
//! `importPendingTranscripts` (`orchestration-v2/legacy/LegacyV1ThreadImporter.ts`) with the
//! parts of `EventSink.write` and `ProjectionStore.apply` its two event types need.
//!
//! Upstream imports a V1 thread's shell and its latest messages when it starts, and the rest of
//! its messages when the thread is first read or changed, or in the background after it starts.
//! Own mode does the second half the same way: each missing message becomes a `message.updated`
//! and a `turn-item.updated` event with their rows, 50 messages per transaction, and the
//! thread's import row is marked done once none is missing.
//!
//! Each step reads what is still missing in its own transaction, so imports of one thread from
//! several places never write a message twice. A message own mode cannot write exactly as
//! upstream would (an attachment with a capture source, a composer context record of a kind own
//! mode does not decode, a time not written as `toISOString` writes it, an assistant quote)
//! refuses the import and writes nothing for it.
//!
//! Which messages are missing and the events each becomes are `tern-server-projection-model`'s
//! `legacy`, re-exported here; this module reads the rows and writes the events.

use std::sync::Arc;

use jiff::Timestamp;
use rusqlite::{OptionalExtension, Transaction, params};
use serde_json::{Value, json};

pub use tern_server_projection_model::legacy::{
    Built, Decoded, NotApplied, PREFIX, Row, attachment, build, missing, readable_search_text,
};

use crate::thread::iso;
use tern_server_store::db::Database;
/// `TRANSCRIPT_EVENT_BATCH_SIZE / 2` messages, two events each.
const BATCH: usize = 50;

/// Why a transcript was not imported.
#[derive(Debug)]
pub enum ImportError {
    /// A message own mode does not write exactly yet, such as "a message with a composer
    /// context record of kind `element`".
    NotApplied(String),
    Sqlite(rusqlite::Error),
}

impl From<rusqlite::Error> for ImportError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Sqlite(error)
    }
}

impl From<NotApplied> for ImportError {
    fn from(NotApplied(what): NotApplied) -> Self {
        Self::NotApplied(what)
    }
}

impl std::fmt::Display for ImportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotApplied(what) => {
                write!(
                    f,
                    "tern-server does not import a V1 transcript holding {what} yet."
                )
            }
            Self::Sqlite(error) => error.fmt(f),
        }
    }
}

impl ImportError {
    /// What own mode does not apply, for a command's refusal.
    pub fn not_applied(what: &str) -> String {
        format!("the V1 transcript import of a thread holding {what}")
    }

    /// `LegacyV1ThreadImportError` as upstream's RPC encodes the cause it carries.
    pub fn cause(&self, thread_id: &str) -> Value {
        json!({
            "name": "LegacyV1ThreadImportError",
            "message": format!("Failed to hydrate transcript for legacy v1 thread {thread_id}."),
            "cause": self.to_string(),
        })
    }
}

pub struct Legacy {
    db: Arc<Database>,
}

impl Legacy {
    pub fn new(db: Arc<Database>) -> Arc<Self> {
        Arc::new(Self { db })
    }

    /// `ensureTranscript`: imports the thread's V1 messages when its import is pending, one batch
    /// per transaction. It blocks.
    pub fn ensure(&self, thread_id: &str) -> Result<(), ImportError> {
        // A cheap look first: almost every thread has nothing to import.
        if !self
            .db
            .snapshot(|transaction| pending(transaction, thread_id))?
        {
            return Ok(());
        }
        // Propagate failures through write so it rolls back even if the last update fails.
        while let Step::More = self
            .db
            .write(|transaction| step(transaction, thread_id, BATCH))?
        {}
        Ok(())
    }

    /// `importPendingTranscripts`, which upstream runs in the background once it starts: every
    /// pending import in the order upstream takes them, a failed one left for the thread's next
    /// read. It blocks.
    pub fn import_pending(&self) {
        let threads: rusqlite::Result<Vec<String>> = self.db.snapshot(|transaction| {
            transaction
                .prepare(
                    "SELECT thread_id FROM orchestration_v2_legacy_imports \
                     WHERE transcript_imported_at IS NULL \
                     ORDER BY shell_imported_at ASC, thread_id ASC",
                )?
                .query_map([], |row| row.get(0))?
                .collect()
        });
        let threads = match threads {
            Ok(threads) => threads,
            Err(error) => {
                tracing::warn!(%error, "could not list pending V1 transcripts");
                return;
            }
        };
        for thread_id in threads {
            if let Err(error) = self.ensure(&thread_id) {
                // Upstream records `last_error` when its own write fails; a refusal here is not a
                // failure upstream would have, so nothing is written for it.
                tracing::warn!(%error, thread = thread_id, "a V1 transcript was not imported");
            }
        }
    }
}

/// `ensureTranscript` inside the caller's transaction, as a project delete imports each thread
/// before it deletes it.
pub fn import_in(
    transaction: &Transaction<'_>,
    thread_id: &str,
) -> rusqlite::Result<Result<(), ImportError>> {
    loop {
        match step(transaction, thread_id, usize::MAX) {
            Ok(Step::Done) => return Ok(Ok(())),
            Ok(Step::More) => {}
            Err(ImportError::Sqlite(error)) => return Err(error),
            Err(refused) => return Ok(Err(refused)),
        }
    }
}

/// Whether the thread's V1 transcript is still to be imported.
pub fn pending(transaction: &Transaction<'_>, thread_id: &str) -> rusqlite::Result<bool> {
    transaction
        .prepare_cached(
            "SELECT transcript_imported_at IS NULL FROM orchestration_v2_legacy_imports \
             WHERE thread_id = ?1 LIMIT 1",
        )?
        .query_row([thread_id], |row| row.get::<_, bool>(0))
        .optional()
        .map(|pending| pending == Some(true))
}

enum Step {
    Done,
    More,
}

/// One import step: the next `limit` missing messages, or the import marked done when none is.
fn step(transaction: &Transaction<'_>, thread_id: &str, limit: usize) -> Result<Step, ImportError> {
    if !pending(transaction, thread_id)? {
        return Ok(Step::Done);
    }
    let messages = list_messages(transaction, thread_id)?;
    let existing = existing_message_events(transaction, thread_id)?;
    let missing = missing(&messages, &existing);
    // Every missing message is built before any is written, so a refusal writes nothing.
    let built = missing
        .iter()
        .map(|row| build(thread_id, row))
        .collect::<Result<Vec<_>, _>>()?;
    let rest = built.len().saturating_sub(limit);
    if !built.is_empty() {
        let mut last = 0;
        for message in built.into_iter().take(limit) {
            last = write(transaction, thread_id, message)?;
        }
        record_projected_sequence(transaction, last)?;
    }
    if rest > 0 {
        return Ok(Step::More);
    }
    // The last batch marks the import done in its own transaction, which upstream commits
    // right after it.
    transaction
        .prepare_cached(
            "UPDATE orchestration_v2_legacy_imports SET transcript_imported_at = ?2, \
             imported_message_count = ?3, last_error = NULL WHERE thread_id = ?1",
        )?
        .execute(params![
            thread_id,
            iso(Timestamp::now().as_millisecond()),
            messages.len() as i64
        ])?;
    Ok(Step::Done)
}

/// `listMessages`.
fn list_messages(transaction: &Transaction<'_>, thread_id: &str) -> rusqlite::Result<Vec<Row>> {
    transaction
        .prepare_cached(
            "SELECT message_id, thread_id, role, text, attachments_json, context_json, \
             is_streaming, created_at, updated_at, \
             ROW_NUMBER() OVER (PARTITION BY thread_id ORDER BY created_at ASC, message_id ASC) \
               AS ordinal \
             FROM projection_thread_messages \
             WHERE thread_id = ?1 AND role IN ('user', 'assistant') \
             ORDER BY created_at ASC, message_id ASC",
        )?
        .query_map([thread_id], |row| {
            Ok(Row {
                message_id: row.get(0)?,
                role: row.get(2)?,
                text: row.get(3)?,
                attachments_json: row.get(4)?,
                context_json: row.get(5)?,
                is_streaming: row.get(6)?,
                created_at: row.get(7)?,
                updated_at: row.get(8)?,
                ordinal: row.get(9)?,
            })
        })?
        .collect()
}

fn existing_message_events(
    transaction: &Transaction<'_>,
    thread_id: &str,
) -> rusqlite::Result<std::collections::HashSet<String>> {
    transaction
        .prepare_cached(
            "SELECT event_id FROM orchestration_events \
             INDEXED BY idx_orchestration_events_agent_stream_sequence \
             WHERE application_event_version = 2 AND aggregate_kind = 'thread' \
               AND stream_id = ?1 AND event_id LIKE ?2",
        )?
        .query_map(params![thread_id, format!("{PREFIX}:message:%")], |row| {
            row.get(0)
        })?
        .collect()
}

/// Writes one message's events and rows, as `EventSink.write` appends, normalizes and projects
/// them. Returns the last event's sequence.
fn write(
    transaction: &Transaction<'_>,
    thread_id: &str,
    mut built: Built,
) -> rusqlite::Result<i64> {
    transaction
        .prepare_cached(
            "INSERT INTO orchestration_v2_turn_item_positions (thread_id, turn_item_id, ordinal) \
             VALUES (?1, ?2, ?3) ON CONFLICT(thread_id, turn_item_id) DO NOTHING",
        )?
        .execute(params![thread_id, built.turn_item_id, built.ordinal])?;
    // `TurnItemPositionStore.normalize`: an item outside any run keeps the position it has.
    let ordinal: i64 = transaction
        .prepare_cached(
            "SELECT ordinal FROM orchestration_v2_turn_item_positions \
             WHERE thread_id = ?1 AND turn_item_id = ?2 LIMIT 1",
        )?
        .query_row(params![thread_id, built.turn_item_id], |row| row.get(0))?;
    built.turn_item.insert("ordinal".into(), json!(ordinal));
    let item_type = built.item_type();
    let message_json = Value::Object(built.message).to_string();
    let item_json = Value::Object(built.turn_item).to_string();

    append(
        transaction,
        &format!("{PREFIX}:message:{}", built.message_id),
        thread_id,
        "message.updated",
        &built.updated_at,
        &message_json,
    )?;
    transaction
        .prepare_cached(
            "INSERT INTO orchestration_v2_projection_messages (message_id, thread_id, run_id, \
             node_id, role, streaming, created_at, updated_at, payload_json, search_text) \
             VALUES (?1, ?2, NULL, NULL, ?3, 0, ?4, ?5, ?6, ?7) \
             ON CONFLICT(message_id) DO UPDATE SET thread_id = excluded.thread_id, \
             run_id = excluded.run_id, node_id = excluded.node_id, role = excluded.role, \
             streaming = excluded.streaming, created_at = excluded.created_at, \
             updated_at = excluded.updated_at, payload_json = excluded.payload_json, \
             search_text = excluded.search_text",
        )?
        .execute(params![
            built.message_id,
            thread_id,
            built.role,
            built.created_at,
            built.updated_at,
            message_json,
            readable_search_text(&built.text),
        ])?;
    touch(transaction, thread_id, &built.updated_at)?;

    let sequence = append(
        transaction,
        &format!("{PREFIX}:turn-item:{}", built.message_id),
        thread_id,
        "turn-item.updated",
        &built.updated_at,
        &item_json,
    )?;
    let item: Value = serde_json::from_str(&item_json).unwrap_or_default();
    transaction
        .prepare_cached(
            "INSERT INTO orchestration_v2_projection_turn_items (turn_item_id, thread_id, run_id, \
             node_id, provider_thread_id, provider_turn_id, parent_item_id, ordinal, type, status, \
             updated_at, payload_json, inline_work_output) \
             VALUES (?1, ?2, NULL, NULL, NULL, NULL, NULL, ?3, ?4, ?5, ?6, ?7, 0) \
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
            built.turn_item_id,
            thread_id,
            ordinal,
            item_type,
            item["status"].as_str(),
            built.updated_at,
            item_json,
        ])?;
    touch(transaction, thread_id, &built.updated_at)?;
    Ok(sequence)
}

/// `appendAgentEvents` for an event the server writes with no command.
fn append(
    transaction: &Transaction<'_>,
    event_id: &str,
    thread_id: &str,
    kind: &str,
    occurred_at: &str,
    payload_json: &str,
) -> rusqlite::Result<i64> {
    transaction
        .prepare_cached(
            "INSERT INTO orchestration_events (event_id, aggregate_kind, stream_id, stream_version, \
             event_type, occurred_at, command_id, causation_event_id, correlation_id, actor_kind, \
             payload_json, metadata_json, application_event_version) \
             VALUES (?1, 'thread', ?2, COALESCE((SELECT MAX(stream_version) + 1 \
             FROM orchestration_events WHERE aggregate_kind = 'thread' AND stream_id = ?2), 0), \
             ?3, ?4, NULL, NULL, NULL, 'server', ?5, '{}', 2) RETURNING sequence",
        )?
        .query_row(
            params![event_id, thread_id, kind, occurred_at, payload_json],
            |row| row.get(0),
        )
}

/// `writeThreadTouches`: an event that is not a thread event moves the thread's `updatedAt`.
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
fn record_projected_sequence(transaction: &Transaction<'_>, sequence: i64) -> rusqlite::Result<()> {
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
            crate::shell::SCHEMA_VERSION,
            sequence,
            iso(Timestamp::now().as_millisecond())
        ])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn database() -> (tempfile::TempDir, Database) {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(dir.path()).unwrap();
        db.write(|tx| {
            tx.execute_batch(
                "INSERT INTO orchestration_v2_legacy_imports (thread_id, source_updated_at, \
                 shell_imported_at, transcript_imported_at, imported_message_count, last_error) \
                 VALUES ('t', '2026-01-01T00:00:00.000Z', '2026-01-02T00:00:00.000Z', NULL, 0, NULL);
                 INSERT INTO projection_thread_messages (message_id, thread_id, role, text, \
                 is_streaming, created_at, updated_at) VALUES \
                 ('m1', 't', 'user', 'one', 0, '2026-01-01T01:00:00.000Z', '2026-01-01T01:00:00.000Z'), \
                 ('m2', 't', 'assistant', 'two', 0, '2026-01-01T01:00:01.000Z', '2026-01-01T01:00:01.000Z');",
            )
        })
        .unwrap();
        (dir, db)
    }

    fn events(db: &Database) -> i64 {
        db.read(|tx| {
            tx.query_row("SELECT COUNT(*) FROM orchestration_events", [], |row| {
                row.get(0)
            })
        })
        .unwrap()
    }

    #[test]
    fn failed_completion_rolls_back_the_entire_batch_and_can_be_retried() {
        let (_dir, db) = database();
        let db = Arc::new(db);
        let legacy = Legacy::new(db.clone());
        db.write(|tx| tx.execute_batch(
            "CREATE TRIGGER interrupt_import BEFORE UPDATE OF transcript_imported_at
             ON orchestration_v2_legacy_imports BEGIN SELECT RAISE(ABORT, 'completion failed'); END;"
        )).unwrap();
        let error = legacy.ensure("t").unwrap_err();
        assert!(matches!(error, ImportError::Sqlite(_)));
        assert_eq!(error.to_string(), "completion failed");
        assert_eq!(events(&db), 0);
        assert!(db.read(|tx| pending(tx, "t")).unwrap());
        for table in [
            "orchestration_v2_projection_messages",
            "orchestration_v2_projection_turn_items",
            "orchestration_v2_turn_item_positions",
        ] {
            let count: i64 = db
                .read(|tx| {
                    tx.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                        row.get(0)
                    })
                })
                .unwrap();
            assert_eq!(count, 0, "{table}");
        }
        db.write(|tx| tx.execute_batch("DROP TRIGGER interrupt_import"))
            .unwrap();
        legacy.ensure("t").unwrap();
        assert_eq!(events(&db), 4);
        assert!(!db.read(|tx| pending(tx, "t")).unwrap());
    }

    #[test]
    fn a_message_own_mode_cannot_write_exactly_refuses_the_import_and_writes_nothing() {
        let (_dir, db) = database();
        db.write(|tx| {
            tx.execute(
                "UPDATE projection_thread_messages SET context_json = '{\"version\":1,\"records\":[{\"version\":1,\"contextId\":\"e\",\"label\":\"e\",\"kind\":\"element\"}]}' \
                 WHERE message_id = 'm2'",
                [],
            )
        })
        .unwrap();
        let db = Arc::new(db);
        let legacy = Legacy::new(db.clone());
        assert!(matches!(
            legacy.ensure("t"),
            Err(ImportError::NotApplied(_))
        ));
        assert_eq!(events(&db), 0);
        assert!(db.read(|tx| pending(tx, "t")).unwrap());
    }

    #[test]
    fn an_import_writes_each_missing_message_once_and_marks_the_thread_done() {
        let (_dir, db) = database();
        let db = Arc::new(db);
        let legacy = Legacy::new(db.clone());
        legacy.ensure("t").unwrap();
        assert_eq!(events(&db), 4);
        assert!(!db.read(|tx| pending(tx, "t")).unwrap());
        // A second import, from any path, finds nothing to do.
        legacy.ensure("t").unwrap();
        db.write(|tx| import_in(tx, "t")).unwrap().unwrap();
        assert_eq!(events(&db), 4);
    }
}
