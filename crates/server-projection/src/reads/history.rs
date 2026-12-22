//! `GET /api/orchestration/threads/:threadId/history` (`getThreadHistoryPage` in
//! `ProjectionStore.ts`) for the query tern sends: the page before a cursor, over the thread's
//! whole timeline index (`readTimelineIndex`).
//!
//! Upstream reads a thread with no fork through a window of rows near the cursor
//! (`openLocalTimeline`), built to select the page the whole index selects; Rust reads the
//! index, which is only the index columns of the thread's items. A fork's index starts with
//! its source's rows through the run it was forked from, then a marker row. What the index
//! holds and how a fork's is put together are `tern-server-projection-model`'s `history::index`.

use std::collections::HashSet;

use rusqlite::Transaction;
use serde_json::Value;

use super::bounded::row_bytes;
use super::js;
use super::paging::{self, InvalidCursor, OLDER_PAGE_POLICY};
use super::projection::{self, Projected, ReadError, Record};
use tern_server_projection_model::history;
use tern_server_projection_model::history::index::{
    Index, IndexItem, IndexRow, Payloads, materialized, stored_items,
};
use tern_server_projection_model::projection::run_ordinal;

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

/// `readTimelineIndex`, with the index of every thread it was forked from.
fn read_index(
    transaction: &Transaction<'_>,
    thread_id: &str,
    seen: &HashSet<String>,
) -> Result<Index, PageError> {
    let thread: Option<String> = transaction
        .prepare_cached(
            "SELECT payload_json FROM orchestration_v2_projection_threads \
             WHERE thread_id = ?1 LIMIT 1",
        )?
        .query_row([thread_id], |row| row.get(0))
        .map(Some)
        .or_else(|error| match error {
            rusqlite::Error::QueryReturnedNoRows => Ok(None),
            error => Err(error),
        })?;
    let thread = js::parse_object(&thread.ok_or(ReadError::NotFound)?).ok_or(ReadError::Payload)?;
    let payloads = |sql: &str| -> Result<Vec<Record>, PageError> {
        let mut statement = transaction.prepare_cached(sql)?;
        let rows = statement.query_map([thread_id], |row| row.get::<_, String>(0))?;
        let mut out = Vec::new();
        for payload in rows {
            out.push(js::parse_object(&payload?).ok_or(ReadError::Payload)?);
        }
        Ok(out)
    };
    let runs = payloads(
        "SELECT payload_json FROM orchestration_v2_projection_runs \
         WHERE thread_id = ?1 ORDER BY ordinal ASC",
    )?;
    let attempts = payloads(
        "SELECT payload_json FROM orchestration_v2_projection_run_attempts \
         WHERE thread_id = ?1 ORDER BY run_id ASC, attempt_ordinal ASC",
    )?;
    let mut statement = transaction.prepare_cached(
        "SELECT item.turn_item_id, item.run_id, item.node_id, item.type, item.ordinal,
          CASE WHEN item.type = 'user_message' THEN json_extract(item.payload_json, '$.inputIntent') END AS input_intent,
          CASE WHEN item.type = 'user_message' THEN json_extract(item.payload_json, '$.createdBy') END AS created_by
        FROM orchestration_v2_projection_turn_items AS item
        WHERE item.thread_id = ?1
        ORDER BY item.ordinal ASC, item.turn_item_id ASC",
    )?;
    let items: Vec<IndexItem> = statement
        .query_map([thread_id], |row| {
            Ok(IndexItem {
                id: row.get(0)?,
                run_id: row.get(1)?,
                node_id: row.get(2)?,
                kind: row.get(3)?,
                ordinal: row.get(4)?,
                input_intent: optional_text(row.get_ref(5)?),
                created_by: optional_text(row.get_ref(6)?),
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    let index = Index::new(thread_id, thread, runs, attempts, items);
    let fork =
        projection::inherited_fork(&index.thread).filter(|(source, _)| !seen.contains(source));
    let Some((source_id, source_run)) = fork else {
        return Ok(index);
    };
    let mut seen = seen.clone();
    seen.insert(thread_id.to_owned());
    let source = read_index(transaction, &source_id, &seen)?;
    let inherited = match run_ordinal(&source.runs, &source_run) {
        Some(source_ordinal) => {
            let members = projection::fork_source_run_ids(transaction, thread_id)?;
            source.inherited(&source_id, source_ordinal, &members)
        }
        None => Vec::new(),
    };
    Ok(index.forked(inherited, &source_id, &source_run))
}

/// A column `json_extract` read: text, or nothing for any other value.
fn optional_text(value: rusqlite::types::ValueRef<'_>) -> Option<String> {
    match value {
        rusqlite::types::ValueRef::Text(text) => Some(String::from_utf8_lossy(text).into_owned()),
        _ => None,
    }
}

/// The page before `cursor`, as `OrchestrationV2ThreadHistoryPage` encodes it.
pub fn page(
    transaction: &Transaction<'_>,
    thread_id: &str,
    cursor_text: &str,
) -> Result<Value, PageError> {
    let cursor = paging::decode_cursor(cursor_text)?;
    let index = read_index(transaction, thread_id, &HashSet::new())?;
    if index.is_deleted() {
        return Err(ReadError::NotFound.into());
    }
    let indexed = index.numbered();
    let sequence = projection::snapshot_sequence(transaction, thread_id)?;
    let policy = OLDER_PAGE_POLICY;
    let end = history::page_end(&indexed, &cursor);
    let page = paging::select_older_page(&indexed, end, sequence, &policy, |_| 0);
    let materialized = materialize(
        transaction,
        thread_id,
        page.rows.iter().map(|index| &indexed[*index]),
    )?;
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
        materialize(
            transaction,
            thread_id,
            missing.iter().map(|index| &indexed[*index]),
        )?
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
    thread_id: &str,
    rows: impl Iterator<Item = &'a IndexRow>,
) -> Result<Vec<Projected>, PageError> {
    let rows: Vec<&IndexRow> = rows.collect();
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let mut statement = transaction.prepare_cached(
        "SELECT item.thread_id, item.turn_item_id, item.payload_json
          FROM orchestration_v2_projection_turn_items item JOIN json_each(?1) wanted
          ON item.thread_id = json_extract(wanted.value, '$.threadId')
            AND item.turn_item_id = json_extract(wanted.value, '$.id')",
    )?;
    let mut payloads = Payloads::new();
    let mut found = statement.query([stored_items(&rows).to_string()])?;
    while let Some(row) = found.next()? {
        payloads.insert((row.get(0)?, row.get(1)?), row.get(2)?);
    }
    let _ = thread_id;
    Ok(materialized(&rows, &payloads).ok_or(ReadError::Payload)?)
}
