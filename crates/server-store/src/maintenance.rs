//! Database maintenance in the background, ported from `DatabaseStorage.ts` and
//! `ProjectionMaintenance.pruneEventStore`:
//!
//! - **Compaction**, every six hours, the first one a minute to six hours after start as the
//!   stamp in `userdata/compacted-at-v2` says: events the projections cover go once they are a
//!   day old (a pass prunes through the mark the previous one left), the events and receipts of
//!   imported V1 threads go, and deleted threads that still hold content are purged.
//! - **Reclaim**, every minute after the first: on a file with incremental auto-vacuum, up to
//!   1,024 free pages go back to the file system.
//!
//! Each page of deletes commits on its own, and a pass rests nine times as long as it works,
//! as upstream's does, so commands never wait long for the writer. The storage status upstream
//! publishes for its settings page is not ported: tern does not show it.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use jiff::Timestamp;
use rusqlite::{Transaction, params};

use super::db::Database;
use super::purge;
use tern_server_wire::time::iso;

/// `RETAINED_EVENT_HISTORY`.
const RETAINED_EVENT_HISTORY_MS: i64 = 24 * 60 * 60 * 1000;
/// `COMPACTION_INTERVAL`.
const COMPACTION_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);
/// `PAGE_SIZE`.
const PAGE_SIZE: i64 = 50;
/// `REFERENCE_SCAN_WINDOW`.
const REFERENCE_SCAN_WINDOW: i64 = 1000;
/// `RECLAIM_PAGES_PER_PASS`.
const RECLAIM_PAGES_PER_PASS: usize = 1024;
const PRUNE_MARK: &str = "event-log-prune-mark";
const PRUNED_THROUGH: &str = "event-log-pruned-through";

/// Starts both loops; they end with the runtime.
pub fn start(db: Arc<Database>) {
    let stamp = db
        .path()
        .parent()
        .unwrap_or(Path::new("."))
        .join("compacted-at-v2");
    let compaction = db.clone();
    tokio::spawn(async move {
        tokio::time::sleep(first_compaction_delay(&stamp, now_ms())).await;
        loop {
            let db = compaction.clone();
            let stamp = stamp.clone();
            let _ = tokio::task::spawn_blocking(move || compact(&db, &stamp)).await;
            tokio::time::sleep(COMPACTION_INTERVAL).await;
        }
    });
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(60)).await;
            let db = db.clone();
            let _ = tokio::task::spawn_blocking(move || {
                if let Err(error) = reclaim(&db) {
                    tracing::warn!(%error, "database space reclamation failed");
                }
            })
            .await;
        }
    });
}

fn now_ms() -> i64 {
    Timestamp::now().as_millisecond()
}

/// A minute to six hours: what is left of the interval since the stamp, at once without one.
fn first_compaction_delay(stamp: &Path, now: i64) -> Duration {
    let interval = i64::try_from(COMPACTION_INTERVAL.as_millis()).unwrap_or(i64::MAX);
    let until_due = std::fs::read_to_string(stamp)
        .ok()
        .and_then(|text| text.trim().parse::<f64>().ok())
        .filter(|at| at.is_finite())
        .map_or(0, |at| at as i64 + interval - now);
    Duration::from_millis(until_due.clamp(60_000, interval) as u64)
}

/// One compaction pass, then its stamp.
fn compact(db: &Database, stamp: &PathBuf) {
    let mut rest = Rest::new();
    match prune_event_store(db, &mut rest) {
        Ok(pruned) => {
            let _ = std::fs::write(stamp, now_ms().to_string());
            if pruned.events > 0 || pruned.receipts > 0 || pruned.purged > 0 {
                tracing::info!(
                    events = pruned.events,
                    receipts = pruned.receipts,
                    purged_rows_changed = pruned.purged,
                    "compacted orchestration history"
                );
            }
        }
        Err(error) => tracing::warn!(%error, "orchestration history compaction failed"),
    }
}

/// Keeps a pass at a tenth of the time: after 25 ms of work it sleeps nine times as long.
struct Rest(Instant);

impl Rest {
    fn new() -> Self {
        Self(Instant::now())
    }

    fn between_pages(&mut self) {
        let elapsed = self.0.elapsed();
        if elapsed < Duration::from_millis(25) {
            return;
        }
        std::thread::sleep(elapsed * 9);
        self.0 = Instant::now();
    }
}

#[derive(Debug, Default, PartialEq)]
struct Pruned {
    events: usize,
    receipts: usize,
    /// Rows the purges changed or removed; upstream's count has only the removed ones.
    purged: usize,
}

fn write_metadata(
    transaction: &Transaction<'_>,
    name: &str,
    sequence: i64,
    at: i64,
) -> rusqlite::Result<()> {
    transaction.execute(
        "INSERT INTO orchestration_v2_projection_metadata \
         (projection_name, schema_version, last_sequence, updated_at) VALUES (?1, ?2, ?3, ?4) \
         ON CONFLICT(projection_name) DO UPDATE SET \
         last_sequence = excluded.last_sequence, updated_at = excluded.updated_at",
        params![name, crate::baseline::SCHEMA_VERSION, sequence, iso(at)],
    )?;
    Ok(())
}

/// `pruneEventStore`.
fn prune_event_store(db: &Database, rest: &mut Rest) -> rusqlite::Result<Pruned> {
    let now = now_ms();
    let read = |name: &'static str| {
        db.read(|transaction| {
            transaction
                .query_row(
                    "SELECT last_sequence, updated_at FROM orchestration_v2_projection_metadata \
                     WHERE projection_name = ?1",
                    [name],
                    |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)),
                )
                .map(Some)
                .or_else(|error| match error {
                    rusqlite::Error::QueryReturnedNoRows => Ok(None),
                    error => Err(error),
                })
        })
    };
    let projected = read("thread-projections")?.map_or(0, |(sequence, _)| sequence);
    let mark = read(PRUNE_MARK)?;
    let pruned_through = read(PRUNED_THROUGH)?.map_or(0, |(sequence, _)| sequence);
    let (head, receipt_row): (i64, i64) = db.read(|transaction| {
        transaction.query_row(
            "SELECT COALESCE((SELECT MAX(sequence) FROM orchestration_events), 0), \
             COALESCE((SELECT MAX(rowid) FROM orchestration_command_receipts), 0)",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
    })?;

    let mut pruned = Pruned::default();
    let mark_is_due = mark.as_ref().is_some_and(|(_, updated_at)| {
        updated_at
            .parse::<Timestamp>()
            .is_ok_and(|at| now - at.as_millisecond() >= RETAINED_EVENT_HISTORY_MS)
    });
    if let Some((mark_sequence, _)) = mark.as_ref().filter(|_| mark_is_due) {
        let through = (*mark_sequence).min(projected).max(pruned_through);
        if through > pruned_through {
            // The boundary goes first, so a resuming client takes a snapshot, never a partial
            // replay.
            db.write(|transaction| write_metadata(transaction, PRUNED_THROUGH, through, now))?;
        }
        pruned.events += prune_events(db, through, head, rest)?;
    }
    if mark.is_none() || mark_is_due {
        db.write(|transaction| write_metadata(transaction, PRUNE_MARK, head, now))?;
    }

    // First, so the legacy prune below takes the V1 events of the threads it marks.
    let threads = db.read(purge::purgeable_threads)?;
    for thread_id in threads {
        pruned.purged += db.write(|transaction| purge::purge_swept(transaction, &thread_id))?;
        rest.between_pages();
    }

    let (events, receipts) = prune_imported_legacy_history(db, head, receipt_row, rest)?;
    pruned.events += events;
    pruned.receipts += receipts;
    Ok(pruned)
}

/// Events that borrow their prompt from an anchor (`promptSequence`) keep it.
const PROMPT_REFERENCE: &str = "event_type IN ('subagent.updated', 'turn-item.updated') \
     AND json_type(payload_json, '$.promptSequence') = 'integer'";

/// `pruneEvents`: through `through`, every event but the newest of its stream, a V1 event, a
/// thread's `thread.created`, a run's start, and an anchor a later event borrows from.
fn prune_events(
    db: &Database,
    through: i64,
    head: i64,
    rest: &mut Rest,
) -> rusqlite::Result<usize> {
    let mut referenced = std::collections::HashSet::new();
    let mut cursor = through;
    while cursor < head {
        let end = (cursor + REFERENCE_SCAN_WINDOW).min(head);
        db.read(|transaction| {
            let mut statement = transaction.prepare(&format!(
                "SELECT json_extract(payload_json, '$.promptSequence') FROM orchestration_events \
                 WHERE sequence > ?1 AND sequence <= ?2 AND {PROMPT_REFERENCE}"
            ))?;
            for sequence in statement.query_map([cursor, end], |row| row.get::<_, i64>(0))? {
                referenced.insert(sequence?);
            }
            Ok::<_, rusqlite::Error>(())
        })?;
        cursor = end;
        rest.between_pages();
    }
    // Stream heads at or below the boundary are kept, so the anchors they borrow stay too.
    db.read(|transaction| {
        let mut statement = transaction.prepare(
            "SELECT json_extract(event.payload_json, '$.promptSequence') \
             FROM (SELECT MAX(sequence) AS sequence FROM orchestration_events \
                   GROUP BY aggregate_kind, stream_id) AS heads \
             JOIN orchestration_events AS event ON event.sequence = heads.sequence \
             WHERE heads.sequence <= ?1 \
               AND event.event_type IN ('subagent.updated', 'turn-item.updated') \
               AND json_type(event.payload_json, '$.promptSequence') = 'integer'",
        )?;
        for sequence in statement.query_map([through], |row| row.get::<_, i64>(0))? {
            referenced.insert(sequence?);
        }
        Ok::<_, rusqlite::Error>(())
    })?;
    rest.between_pages();

    let mut references_through = head;
    let mut deleted = 0;
    let mut cursor = 0;
    while cursor < through {
        let rows: Vec<(i64, bool)> = db.read(|transaction| {
            transaction
                .prepare_cached(
                    "SELECT event.sequence, CASE \
                       WHEN event.application_event_version = 1 THEN 0 \
                       WHEN event.event_type = 'thread.created' THEN 0 \
                       WHEN event.event_type = 'run.updated' \
                         AND json_extract(event.payload_json, '$.status') = 'running' THEN 0 \
                       WHEN event.sequence = ( \
                         SELECT MAX(newer.sequence) FROM orchestration_events AS newer \
                         WHERE newer.aggregate_kind = event.aggregate_kind \
                           AND newer.stream_id = event.stream_id) THEN 0 \
                       ELSE 1 END \
                     FROM orchestration_events AS event \
                     WHERE event.sequence > ?1 AND event.sequence <= ?2 \
                     ORDER BY event.sequence ASC LIMIT ?3",
                )?
                .query_map([cursor, through, PAGE_SIZE], |row| {
                    Ok((row.get(0)?, row.get::<_, i64>(1)? == 1))
                })?
                .collect()
        })?;
        let candidates: Vec<i64> = rows
            .iter()
            .filter(|(_, prunable)| *prunable)
            .map(|(sequence, _)| *sequence)
            .collect();
        if !candidates.is_empty() {
            deleted += db.write(|transaction| {
                // Events appended since the scan may borrow a prompt from a candidate.
                let mut statement = transaction.prepare_cached(
                    "SELECT sequence, CASE \
                       WHEN event_type IN ('subagent.updated', 'turn-item.updated') \
                         AND json_type(payload_json, '$.promptSequence') = 'integer' \
                       THEN json_extract(payload_json, '$.promptSequence') END \
                     FROM orchestration_events WHERE sequence > ?1",
                )?;
                let appended = statement
                    .query_map([references_through], |row| {
                        Ok((row.get::<_, i64>(0)?, row.get::<_, Option<i64>>(1)?))
                    })?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                for (sequence, prompt) in appended {
                    if let Some(prompt) = prompt {
                        referenced.insert(prompt);
                    }
                    references_through = references_through.max(sequence);
                }
                let obsolete: Vec<i64> = candidates
                    .iter()
                    .copied()
                    .filter(|sequence| !referenced.contains(sequence))
                    .collect();
                delete_sequences(transaction, &obsolete)
            })?;
        }
        rest.between_pages();
        if (rows.len() as i64) < PAGE_SIZE {
            break;
        }
        cursor = rows.last().map_or(through, |(sequence, _)| *sequence);
    }
    Ok(deleted)
}

fn delete_sequences(transaction: &Transaction<'_>, sequences: &[i64]) -> rusqlite::Result<usize> {
    if sequences.is_empty() {
        return Ok(0);
    }
    transaction.execute(
        "DELETE FROM orchestration_events WHERE sequence IN (SELECT value FROM json_each(?1))",
        [serde_json::to_string(sequences)
            .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?],
    )
}

/// `pruneImportedLegacyHistory`: an imported V1 thread is served from V2 rows, so its V1
/// events and receipts have no reader.
fn prune_imported_legacy_history(
    db: &Database,
    through: i64,
    through_receipt: i64,
    rest: &mut Rest,
) -> rusqlite::Result<(usize, usize)> {
    let mut events = 0;
    let mut cursor = 0;
    loop {
        let rows: Vec<(i64, bool)> = db.read(|transaction| {
            transaction
                .prepare_cached(
                    "SELECT event.sequence, event.aggregate_kind = 'thread' AND EXISTS ( \
                       SELECT 1 FROM orchestration_v2_legacy_imports AS legacy_import \
                       WHERE legacy_import.thread_id = event.stream_id \
                         AND legacy_import.transcript_imported_at IS NOT NULL) \
                     FROM orchestration_events AS event \
                       INDEXED BY idx_orchestration_events_application_sequence \
                     WHERE event.application_event_version = 1 \
                       AND event.sequence > ?1 AND event.sequence <= ?2 \
                     ORDER BY event.sequence ASC LIMIT ?3",
                )?
                .query_map([cursor, through, PAGE_SIZE], |row| {
                    Ok((row.get(0)?, row.get::<_, i64>(1)? == 1))
                })?
                .collect()
        })?;
        let obsolete: Vec<i64> = rows
            .iter()
            .filter(|(_, imported)| *imported)
            .map(|(sequence, _)| *sequence)
            .collect();
        if !obsolete.is_empty() {
            events += db.write(|transaction| delete_sequences(transaction, &obsolete))?;
        }
        rest.between_pages();
        if (rows.len() as i64) < PAGE_SIZE {
            break;
        }
        cursor = rows.last().map_or(cursor, |(sequence, _)| *sequence);
    }
    let mut receipts = 0;
    let mut cursor = 0;
    loop {
        let rows: Vec<(i64, String, bool)> = db.read(|transaction| {
            transaction
                .prepare_cached(
                    "SELECT receipt.rowid, receipt.command_id, \
                       receipt.command_type = 'legacy' AND receipt.aggregate_kind = 'thread' \
                       AND EXISTS ( \
                         SELECT 1 FROM orchestration_v2_legacy_imports AS legacy_import \
                         WHERE legacy_import.thread_id = receipt.aggregate_id \
                           AND legacy_import.transcript_imported_at IS NOT NULL) \
                     FROM orchestration_command_receipts AS receipt \
                     WHERE receipt.rowid > ?1 AND receipt.rowid <= ?2 \
                     ORDER BY receipt.rowid ASC LIMIT ?3",
                )?
                .query_map([cursor, through_receipt, PAGE_SIZE], |row| {
                    Ok((row.get(0)?, row.get(1)?, row.get::<_, i64>(2)? == 1))
                })?
                .collect()
        })?;
        let obsolete: Vec<&String> = rows
            .iter()
            .filter(|(_, _, imported)| *imported)
            .map(|(_, command_id, _)| command_id)
            .collect();
        if !obsolete.is_empty() {
            receipts += db.write(|transaction| {
                transaction.execute(
                    "DELETE FROM orchestration_command_receipts \
                     WHERE command_id IN (SELECT value FROM json_each(?1))",
                    [serde_json::to_string(&obsolete)
                        .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?],
                )
            })?;
        }
        rest.between_pages();
        if (rows.len() as i64) < PAGE_SIZE {
            break;
        }
        cursor = rows.last().map_or(cursor, |(row, _, _)| *row);
    }
    Ok((events, receipts))
}

/// `reclaim`: on a file with incremental auto-vacuum, free pages go back one at a time.
fn reclaim(db: &Database) -> rusqlite::Result<()> {
    let incremental = db.read(|transaction| {
        transaction.query_row("PRAGMA auto_vacuum", [], |row| row.get::<_, i64>(0))
    })? == 2;
    if !incremental {
        return Ok(());
    }
    for _ in 0..RECLAIM_PAGES_PER_PASS {
        let free = db.read(|transaction| {
            transaction.query_row("PRAGMA freelist_count", [], |row| row.get::<_, i64>(0))
        })?;
        if free == 0 {
            break;
        }
        db.write(|transaction| transaction.execute_batch("PRAGMA incremental_vacuum(1)"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_compaction_waits_for_what_is_left_of_the_interval() {
        let dir = tempfile::tempdir().unwrap();
        let stamp = dir.path().join("compacted-at-v2");
        let hour = 60 * 60 * 1000;
        assert_eq!(
            first_compaction_delay(&stamp, 10 * hour),
            Duration::from_secs(60)
        );
        std::fs::write(&stamp, (10 * hour).to_string()).unwrap();
        assert_eq!(
            first_compaction_delay(&stamp, 12 * hour),
            Duration::from_secs(4 * 60 * 60)
        );
        assert_eq!(
            first_compaction_delay(&stamp, 20 * hour),
            Duration::from_secs(60)
        );
    }
}
