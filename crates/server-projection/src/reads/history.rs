//! `GET /api/orchestration/threads/:threadId/history` (`getThreadHistoryPage` in
//! `ProjectionStore.ts`) for the query tern sends: the page before a cursor, over the thread's
//! whole timeline index (`readTimelineIndex`).
//!
//! Upstream reads a thread with no fork through a window of rows near the cursor
//! (`openLocalTimeline`), built to select the page the whole index selects; Rust reads the
//! index, which is only the index columns of the thread's items. A fork's index starts with
//! its source's rows through the run it was forked from, then a marker row.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use rusqlite::Transaction;
use serde_json::{Map, Value, json};

use super::bounded::row_bytes;
use super::js;
use super::paging::{self, CursorRow, HistoryItem, HistoryRow, InvalidCursor, OLDER_PAGE_POLICY};
use super::projection::{self, Projected, ReadError, Record};
use super::visibility::{self, Visibility};
use super::wire;

/// `TimelineIndexItem`: what the index reads of an item.
#[derive(Debug, Clone)]
struct IndexItem {
    id: String,
    run_id: Option<String>,
    node_id: Option<String>,
    kind: String,
    ordinal: i64,
    input_intent: Option<String>,
    created_by: Option<String>,
}

impl HistoryItem for IndexItem {
    fn kind(&self) -> &str {
        &self.kind
    }

    fn run_id(&self) -> Option<&str> {
        self.run_id.as_deref()
    }

    fn input_intent(&self) -> Option<&str> {
        self.input_intent.as_deref()
    }

    fn created_by(&self) -> Option<&str> {
        self.created_by.as_deref()
    }
}

/// `IndexedTimelineRow`, whose position is its place in the visible index.
#[derive(Debug, Clone)]
struct IndexRow {
    position: usize,
    /// The thread the row's item is stored in.
    thread_id: Arc<str>,
    visibility: &'static str,
    item: IndexItem,
    /// A fork's marker row, which no thread stores.
    synthetic: Option<Arc<Record>>,
}

impl HistoryRow for IndexRow {
    type Item = IndexItem;

    fn position(&self) -> usize {
        self.position
    }

    fn source_thread_id(&self) -> &str {
        &self.thread_id
    }

    fn source_item_id(&self) -> &str {
        &self.item.id
    }

    fn item(&self) -> &IndexItem {
        &self.item
    }
}

impl CursorRow for IndexRow {
    fn ordinal_or_position(&self) -> i64 {
        self.item.ordinal
    }
}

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

fn text<'a>(record: &'a Record, key: &str) -> Option<&'a str> {
    record.get(key).and_then(Value::as_str)
}

/// `readTimelineIndex`: a thread's records, its own items, and its visible rows in timeline
/// order, a fork's source rows and marker first.
struct Index {
    thread: Record,
    local: Vec<IndexRow>,
    visible: Vec<IndexRow>,
    runs: Vec<Record>,
    attempts: Vec<Record>,
}

fn as_item(item: &IndexItem) -> visibility::Item<'_> {
    visibility::Item {
        kind: &item.kind,
        run_id: item.run_id.as_deref(),
        node_id: item.node_id.as_deref(),
        input_intent: item.input_intent.as_deref(),
    }
}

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
    let visibility = Visibility::new(
        runs.iter().map(|run| visibility::Run {
            id: text(run, "id").unwrap_or_default(),
            status: text(run, "status").unwrap_or_default(),
            started: run.get("startedAt").is_some_and(|value| !value.is_null()),
        }),
        attempts.iter().map(|attempt| visibility::Attempt {
            run_id: text(attempt, "runId").unwrap_or_default(),
            root_node_id: text(attempt, "rootNodeId").unwrap_or_default(),
            status: text(attempt, "status").unwrap_or_default(),
        }),
        items.iter().map(as_item),
    );
    let thread_key: Arc<str> = Arc::from(thread_id);
    let local: Vec<IndexRow> = items
        .into_iter()
        .map(|item| IndexRow {
            position: 0,
            thread_id: thread_key.clone(),
            visibility: "local",
            item,
            synthetic: None,
        })
        .collect();
    let own: Vec<IndexRow> = local
        .iter()
        .filter(|row| visibility.is_visible(as_item(&row.item)))
        .cloned()
        .collect();
    let fork = projection::inherited_fork(&thread).filter(|(source, _)| !seen.contains(source));
    let Some((source_id, source_run)) = fork else {
        return Ok(Index {
            thread,
            local,
            visible: own,
            runs,
            attempts,
        });
    };
    let mut seen = seen.clone();
    seen.insert(thread_id.to_owned());
    let source = read_index(transaction, &source_id, &seen)?;
    let mut visible = Vec::new();
    if let Some(run) = source
        .runs
        .iter()
        .find(|run| text(run, "id") == Some(&source_run))
    {
        let source_ordinal = run.get("ordinal").and_then(Value::as_i64).unwrap_or(0);
        // `forkMemberRunOrdinals`.
        let members: HashSet<String> =
            serde_json::from_str(&projection::fork_source_run_ids(transaction, thread_id)?)
                .unwrap_or_default();
        let ordinals: HashMap<&str, i64> = source
            .runs
            .iter()
            .filter_map(|run| {
                let id = text(run, "id")?;
                members
                    .contains(id)
                    .then(|| (id, run.get("ordinal").and_then(Value::as_i64).unwrap_or(0)))
            })
            .collect();
        let imported = text(&source.thread, "historyOrigin") == Some("v1_import");
        // `createInheritedTurnItemVisibility`.
        let cancelled: HashSet<&str> = source
            .attempts
            .iter()
            .filter(|attempt| text(attempt, "status") == Some("cancelled"))
            .filter_map(|attempt| text(attempt, "runId"))
            .collect();
        let inherited_visibility = Visibility::new(
            source.runs.iter().filter_map(|run| {
                let id = text(run, "id").unwrap_or_default();
                let status = match text(run, "status").unwrap_or_default() {
                    "rolled_back" if cancelled.contains(id) => "cancelled",
                    "rolled_back" => return None,
                    other => other,
                };
                Some(visibility::Run {
                    id,
                    status,
                    started: run.get("startedAt").is_some_and(|value| !value.is_null()),
                })
            }),
            source.attempts.iter().map(|attempt| visibility::Attempt {
                run_id: text(attempt, "runId").unwrap_or_default(),
                root_node_id: text(attempt, "rootNodeId").unwrap_or_default(),
                status: text(attempt, "status").unwrap_or_default(),
            }),
            source.local.iter().map(|row| as_item(&row.item)),
        );
        visible.extend(
            source
                .visible
                .iter()
                .filter(|row| &*row.thread_id != source_id.as_str() || row.item.kind == "fork")
                .cloned(),
        );
        visible.extend(
            source
                .local
                .iter()
                .filter(|row| {
                    inherited_visibility.is_visible(as_item(&row.item))
                        && match &row.item.run_id {
                            None => imported,
                            Some(run) => ordinals
                                .get(run.as_str())
                                .is_some_and(|ordinal| *ordinal <= source_ordinal),
                        }
                })
                .cloned(),
        );
        for row in &mut visible {
            row.visibility = "inherited";
        }
    }
    let marker = projection::fork_marker(&thread, &source_id, &source_run);
    visible.push(IndexRow {
        position: 0,
        thread_id: Arc::from(source_id.as_str()),
        visibility: "synthetic",
        item: IndexItem {
            id: text(&marker, "id").unwrap_or_default().to_owned(),
            run_id: None,
            node_id: None,
            kind: "fork".to_owned(),
            ordinal: 0,
            input_intent: None,
            created_by: None,
        },
        synthetic: Some(Arc::new(marker)),
    });
    visible.extend(own);
    Ok(Index {
        thread,
        local,
        visible,
        runs,
        attempts,
    })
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
    if index
        .thread
        .get("deletedAt")
        .is_some_and(|deleted| !deleted.is_null())
    {
        return Err(ReadError::NotFound.into());
    }
    let indexed: Vec<IndexRow> = index
        .visible
        .into_iter()
        .enumerate()
        .map(|(position, row)| IndexRow { position, ..row })
        .collect();
    let sequence = projection::snapshot_sequence(transaction, thread_id)?;
    let policy = OLDER_PAGE_POLICY;
    // Folding can hide the cursor's row; the page then ends at the first row kept from it on.
    let end = match indexed.get(paging::find_cursor_end(&indexed, &cursor)) {
        Some(row) => row.position,
        None => indexed.len(),
    };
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
    let requests = if bounded_rows
        .iter()
        .any(|row| row.item.kind() == "run_interrupt_result")
    {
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
    let rows: Vec<Projected> = requests
        .into_iter()
        .chain(bounded_rows.into_iter().cloned())
        .enumerate()
        .map(|(position, row)| Projected { position, ..row })
        .collect();
    let subagent_ids: Vec<&str> = rows
        .iter()
        .filter(|row| row.item.kind() == "subagent" && row.source_thread_id == thread_id)
        .filter_map(|row| text(&row.item, "subagentId"))
        .collect();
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
    let mut answer = Map::new();
    answer.insert("snapshotSequence".into(), sequence.into());
    answer.insert(
        "items".into(),
        Value::Array(
            rows.iter()
                .map(|row| {
                    json!({
                        "position": row.position,
                        "visibility": row.visibility,
                        "sourceThreadId": row.source_thread_id,
                        "sourceItemId": row.source_item_id,
                        "item": Value::Object((*row.item).clone()),
                    })
                })
                .collect(),
        ),
    );
    let next_cursor = if bounded.has_more_history {
        bounded.next_cursor
    } else {
        page.next_cursor
    };
    answer.insert(
        "nextCursor".into(),
        next_cursor.map_or(Value::Null, Value::String),
    );
    answer.insert(
        "hasMoreHistory".into(),
        (bounded.has_more_history || page.has_more_history).into(),
    );
    if !subagents.is_empty() {
        answer.insert("subagents".into(), Value::Array(subagents));
    }
    let mut answer = Value::Object(answer);
    js::to_wire(&mut answer);
    Ok(answer)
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
    let sources: Vec<Value> = rows
        .iter()
        .filter(|row| row.synthetic.is_none())
        .map(|row| json!({ "threadId": &*row.thread_id, "id": row.item.id }))
        .collect();
    let mut statement = transaction.prepare_cached(
        "SELECT item.thread_id, item.turn_item_id, item.payload_json
          FROM orchestration_v2_projection_turn_items item JOIN json_each(?1) wanted
          ON item.thread_id = json_extract(wanted.value, '$.threadId')
            AND item.turn_item_id = json_extract(wanted.value, '$.id')",
    )?;
    let mut payloads: HashMap<(String, String), String> = HashMap::new();
    let mut found = statement.query([Value::Array(sources).to_string()])?;
    while let Some(row) = found.next()? {
        payloads.insert((row.get(0)?, row.get(1)?), row.get(2)?);
    }
    let _ = thread_id;
    rows.into_iter()
        .map(|row| {
            let item = match &row.synthetic {
                Some(marker) => (**marker).clone(),
                None => {
                    let payload = payloads
                        .get(&(row.thread_id.to_string(), row.item.id.clone()))
                        .ok_or(ReadError::Payload)?;
                    js::parse_object(payload).ok_or(ReadError::Payload)?
                }
            };
            Ok(Projected {
                position: row.position,
                visibility: row.visibility,
                source_thread_id: row.thread_id.to_string(),
                source_item_id: row.item.id.clone(),
                item: Arc::new(wire::project_turn_item(item)),
            })
        })
        .collect()
}
