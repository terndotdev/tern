//! `GET /api/orchestration/threads/:threadId/history` (`getThreadHistoryPage` in
//! `ProjectionStore.ts`) for the query tern sends: the page before a cursor, over the thread's
//! whole timeline index (`timeline::index`).
//!
//! Upstream reads a thread with no fork through a window of rows near the cursor
//! (`openLocalTimeline`), built to select the page the whole index selects; Rust reads the
//! index, which is only the index columns of the thread's items.

use rusqlite::Transaction;
use serde_json::Value;

use super::bounded::row_bytes;
use super::js;
use super::paging::{self, InvalidCursor, OLDER_PAGE_POLICY};
use super::projection::{self, Projected, ReadError};
use super::timeline;
use tern_server_projection_model::history;
use tern_server_projection_model::history::index::{IndexRow, materialized};

/// Why a page cannot be read.
#[derive(Debug)]
pub enum PageError {
    InvalidCursor,
    Read(ReadError),
    /// The V1 transcript import the page waits for failed.
    Import(crate::legacy::ImportError),
}

impl From<ReadError> for PageError {
    fn from(error: ReadError) -> Self {
        Self::Read(error)
    }
}

impl From<rusqlite::Error> for PageError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Read(ReadError::Sqlite(error))
    }
}

impl From<InvalidCursor> for PageError {
    fn from(_: InvalidCursor) -> Self {
        Self::InvalidCursor
    }
}

/// The page before `cursor`, as `OrchestrationV2ThreadHistoryPage` encodes it.
pub fn page(
    transaction: &Transaction<'_>,
    thread_id: &str,
    cursor_text: &str,
) -> Result<Value, PageError> {
    let cursor = paging::decode_cursor(cursor_text)?;
    let index = timeline::index(transaction, thread_id)?;
    if index.is_deleted() {
        return Err(ReadError::NotFound.into());
    }
    let indexed = index.numbered();
    let sequence = projection::snapshot_sequence(transaction, thread_id)?;
    let policy = OLDER_PAGE_POLICY;
    let end = history::page_end(&indexed, &cursor);
    let page = paging::select_older_page(&indexed, end, sequence, &policy, |_| 0);
    let materialized = materialize(transaction, page.rows.iter().map(|index| &indexed[*index]))?;
    let bounded = paging::select_older_page(
        &materialized,
        materialized.len(),
        sequence,
        &policy,
        row_bytes,
    );
    let bounded_rows: Vec<&Projected> = bounded
        .rows
        .iter()
        .map(|index| &materialized[*index])
        .collect();
    let requests = if history::holds_interrupt_results(&bounded_rows) {
        let missing =
            paging::missing_interrupt_requests(&indexed, bounded_rows.iter().map(|row| &*row.item));
        materialize(transaction, missing.iter().map(|index| &indexed[*index]))?
    } else {
        Vec::new()
    };
    let rows = history::page_rows(requests, bounded_rows);
    let subagent_ids = history::subagent_ids(&rows, thread_id);
    let subagents: Vec<Value> = if subagent_ids.is_empty() {
        Vec::new()
    } else {
        #[expect(
            clippy::expect_used,
            reason = "Only a vector of string references is encoded into memory"
        )]
        let ids = serde_json::to_string(&subagent_ids).expect("strings encode");
        let mut statement = transaction.prepare_cached(
            "SELECT payload_json FROM orchestration_v2_projection_subagents
            WHERE thread_id = ?1
              AND subagent_id IN (SELECT value FROM json_each(?2))
            ORDER BY COALESCE(started_at, ''), subagent_id ASC",
        )?;
        let payloads = statement.query_map(rusqlite::params![thread_id, ids], |row| {
            row.get::<_, String>(0)
        })?;
        let mut out = Vec::new();
        for payload in payloads {
            out.push(Value::Object(
                js::parse_object(&payload?).ok_or(ReadError::Payload)?,
            ));
        }
        out
    };
    Ok(history::page_value(
        sequence, &rows, page, bounded, subagents,
    ))
}

/// `materializeHistoryRows`: each row's stored item, projected for the wire, at its place in
/// the index.
fn materialize<'a>(
    transaction: &Transaction<'_>,
    rows: impl Iterator<Item = &'a IndexRow>,
) -> Result<Vec<Projected>, ReadError> {
    let rows: Vec<&IndexRow> = rows.collect();
    let payloads = timeline::payloads(transaction, &rows)?;
    materialized(&rows, &payloads).ok_or(ReadError::Payload)
}
