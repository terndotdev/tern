//! A thread's timeline read by its index (`readTimelineIndex` in `ProjectionStore.ts`), for the
//! reads that need some of its items or something small of each: the history route's page
//! (`history`), the agent tools' (`page`) and a walk over every item (`walk`).
//!
//! The index is only the index columns of the thread's items, so what these reads hold grows
//! with a thread's length and not with its content. `projection::snapshot` holds all of that as
//! JSON values, several times the bytes the database stores (#1391). `conversation` reads the index
//! of the messages alone, for the thread's questions (`questions`).
//! A fork's index starts with its source's rows through the run it was forked from, then a
//! marker row. What the index holds and how a fork's is put together are
//! `tern-server-projection-model`'s `history::index`.

use std::collections::HashSet;

use rusqlite::Transaction;
use serde_json::{Map, Value};

use super::js;
use super::projection::{self, ReadError, Record};
use tern_server_projection_model::history::index::{
    Index, IndexItem, IndexRow, Payloads, stored, stored_items,
};
use tern_server_projection_model::projection::run_ordinal;
use tern_server_projection_model::records::TimelineQuery;

/// How many items [`walk`] holds at a time.
const WALKED_AT_ONCE: usize = 64;

/// What an index reads of a thread: its runs and their attempts, as JSON objects, and its items.
struct Columns {
    runs: &'static str,
    attempts: &'static str,
    items: &'static str,
}

/// Every item, with the runs and attempts as stored.
const TIMELINE: Columns = Columns {
    runs: "SELECT payload_json FROM orchestration_v2_projection_runs \
         WHERE thread_id = ?1 ORDER BY ordinal ASC",
    attempts: "SELECT payload_json FROM orchestration_v2_projection_run_attempts \
         WHERE thread_id = ?1 ORDER BY run_id ASC, attempt_ordinal ASC",
    items: "SELECT item.turn_item_id, item.run_id,
          CASE WHEN item.type = 'run_interrupt_result' THEN item.node_id END AS node_id,
          item.type, item.ordinal,
          CASE WHEN item.type = 'user_message' THEN json_extract(item.payload_json, '$.inputIntent') END AS input_intent,
          CASE WHEN item.type = 'user_message' THEN json_extract(item.payload_json, '$.createdBy') END AS created_by
        FROM orchestration_v2_projection_turn_items AS item
        WHERE item.thread_id = ?1
        ORDER BY item.ordinal ASC, item.turn_item_id ASC",
};

/// The messages and plans that show as rows, with what tells of a run and an attempt which of
/// them do. Clients leave out a queued message until it is delivered, also once its run left the
/// queue (`timeline::entries` in `tern-conversation`).
///
/// The index named passes over the work between them, most of a thread. It is a partial one,
/// which SQLite takes only for a query that says `type NOT IN` as the index does. Left to choose,
/// SQLite reads every item for the index that has their order.
const CONVERSATION: Columns = Columns {
    runs: "SELECT json_object('id', run_id, 'ordinal', ordinal, 'status', status,
          'startedAt', json_extract(payload_json, '$.startedAt'))
        FROM orchestration_v2_projection_runs WHERE thread_id = ?1 ORDER BY ordinal ASC",
    attempts: "SELECT json_object('runId', run_id, 'rootNodeId', root_node_id, 'status', status)
        FROM orchestration_v2_projection_run_attempts WHERE thread_id = ?1",
    items: "SELECT turn_item_id, run_id, NULL, type, ordinal,
          CASE WHEN type = 'user_message' THEN json_extract(payload_json, '$.inputIntent') END AS input_intent,
          NULL
        FROM orchestration_v2_projection_turn_items
          INDEXED BY orchestration_v2_projection_turn_items_conversation_idx
        WHERE thread_id = ?1
          AND type NOT IN (
            'command_execution', 'reasoning', 'file_change', 'file_search', 'web_search', 'dynamic_tool'
          )
          AND type IN ('user_message', 'assistant_message', 'proposed_plan')
          AND NOT (status = 'pending' AND input_intent IS 'queued_turn')
        ORDER BY ordinal ASC, turn_item_id ASC",
};

/// `readTimelineIndex`, with the index of every thread it was forked from.
pub fn index(transaction: &Transaction<'_>, thread_id: &str) -> Result<Index, ReadError> {
    read_index(transaction, thread_id, &TIMELINE, &HashSet::new())
}

/// The messages and plans [`index`] shows, in the same order and with a fork's markers among them,
/// less the queued messages clients leave out.
pub fn conversation(
    transaction: &Transaction<'_>,
    thread_id: &str,
) -> Result<Vec<IndexRow>, ReadError> {
    read_index(transaction, thread_id, &CONVERSATION, &HashSet::new()).map(|index| index.visible)
}

fn read_index(
    transaction: &Transaction<'_>,
    thread_id: &str,
    columns: &Columns,
    seen: &HashSet<String>,
) -> Result<Index, ReadError> {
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
    let payloads = |sql: &str| -> Result<Vec<Record>, ReadError> {
        let mut statement = transaction.prepare_cached(sql)?;
        let rows = statement.query_map([thread_id], |row| row.get::<_, String>(0))?;
        let mut out = Vec::new();
        for payload in rows {
            out.push(js::parse_object(&payload?).ok_or(ReadError::Payload)?);
        }
        Ok(out)
    };
    let runs = payloads(columns.runs)?;
    let attempts = payloads(columns.attempts)?;
    let mut statement = transaction.prepare_cached(columns.items)?;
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
    let source = read_index(transaction, &source_id, columns, &seen)?;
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
pub(super) fn optional_text(value: rusqlite::types::ValueRef<'_>) -> Option<String> {
    match value {
        rusqlite::types::ValueRef::Text(text) => Some(String::from_utf8_lossy(text).into_owned()),
        _ => None,
    }
}

/// The stored items of `rows`, by their thread and id.
pub fn payloads(transaction: &Transaction<'_>, rows: &[&IndexRow]) -> rusqlite::Result<Payloads> {
    let mut payloads = Payloads::new();
    if rows.is_empty() {
        return Ok(payloads);
    }
    let mut statement = transaction.prepare_cached(
        "SELECT item.thread_id, item.turn_item_id, item.payload_json
          FROM orchestration_v2_projection_turn_items item JOIN json_each(?1) wanted
          ON item.thread_id = json_extract(wanted.value, '$.threadId')
            AND item.turn_item_id = json_extract(wanted.value, '$.id')",
    )?;
    let mut found = statement.query([stored_items(rows).to_string()])?;
    while let Some(row) = found.next()? {
        payloads.insert((row.get(0)?, row.get(1)?), row.get(2)?);
    }
    Ok(payloads)
}

/// `getTimelinePage` for the options `tern_thread_read` passes: the thread's visible rows, its fork
/// source's history included, filtered by view or to one item, and paged by position.
pub fn page(
    transaction: &Transaction<'_>,
    thread_id: &str,
    options: &Map<String, Value>,
) -> Result<Value, ReadError> {
    let query = TimelineQuery::read(options).map_err(ReadError::Unsupported)?;
    let visible = index(transaction, thread_id)?.numbered();
    let page = query.select(&visible);
    let rows: Vec<&IndexRow> = page
        .positions
        .iter()
        .map(|&position| &visible[position])
        .collect();
    let items = stored(&rows, &payloads(transaction, &rows)?).ok_or(ReadError::Payload)?;
    Ok(page.value(items))
}

/// Shows `visit` every visible row of the thread in timeline order, its fork source's history
/// first, with the item of the ones whose type `reads` names, a few items at a time. Returns the
/// thread and its own runs. A deleted thread is a missing one, as in `projection::snapshot`.
pub fn walk(
    transaction: &Transaction<'_>,
    thread_id: &str,
    reads: impl Fn(&str) -> bool,
    mut visit: impl FnMut(&IndexRow, Option<&Record>),
) -> Result<(Record, Vec<Record>), ReadError> {
    let mut index = index(transaction, thread_id)?;
    if index.is_deleted() {
        return Err(ReadError::NotFound);
    }
    let thread = std::mem::take(&mut index.thread);
    let runs = std::mem::take(&mut index.runs);
    for rows in index.numbered().chunks(WALKED_AT_ONCE) {
        let wanted: Vec<&IndexRow> = rows.iter().filter(|row| reads(&row.item.kind)).collect();
        let items = stored(&wanted, &payloads(transaction, &wanted)?).ok_or(ReadError::Payload)?;
        let mut items = items.iter().peekable();
        for row in rows {
            let item = items.next_if(|item| item.position == row.position);
            visit(row, item.map(|item| &*item.item));
        }
    }
    Ok((thread, runs))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use serde_json::json;
    use tern_server_projection_model::projection::Projected;
    use tern_server_store::db::Database;

    use super::*;

    const AT: &str = "2026-12-24T00:00:00.000Z";

    /// Writes thread `id` with runs `id-r1` to `id-r3`, the last rolled back, and queued
    /// `id-r4`, each with a prompt, a command and an answer.
    fn thread(tx: &Transaction<'_>, id: &str, forked_from: Value) -> rusqlite::Result<()> {
        let payload = json!({ "id": id, "forkedFrom": forked_from, "createdAt": AT });
        tx.execute(
            "INSERT INTO orchestration_v2_projection_threads (thread_id, project_id, title, \
             default_provider, runtime_mode, interaction_mode, created_at, updated_at, \
             payload_json) VALUES (?1, 'p', ?1, 'codex', 'auto', 'default', ?2, ?2, ?3)",
            [id, AT, &payload.to_string()],
        )?;
        let mut ordinal = 0;
        for (run, status) in (1_i64..).zip(["completed", "completed", "rolled_back", "queued"]) {
            let run_id = format!("{id}-r{run}");
            let payload = json!({ "id": run_id, "ordinal": run, "status": status });
            tx.execute(
                "INSERT INTO orchestration_v2_projection_runs (run_id, thread_id, ordinal, \
                 provider, status, requested_at, payload_json) \
                 VALUES (?1, ?2, ?3, 'codex', ?4, ?5, ?6)",
                rusqlite::params![run_id, id, run, status, AT, payload.to_string()],
            )?;
            for kind in [
                "user_message",
                "command_execution",
                "run_interrupt_result",
                "assistant_message",
            ] {
                ordinal += 1;
                let item = format!("{id}-i{ordinal}");
                let payload = json!({
                    "id": item, "threadId": id, "runId": run_id, "nodeId": "n", "type": kind,
                    "ordinal": ordinal, "text": format!("{kind} of {run_id}"),
                    "output": "every line of it", "inputIntent": "queued_turn",
                });
                tx.execute(
                    "INSERT INTO orchestration_v2_projection_turn_items (turn_item_id, \
                     thread_id, run_id, node_id, ordinal, type, status, updated_at, payload_json) \
                     VALUES (?1, ?2, ?3, 'n', ?4, ?5, 'completed', ?6, ?7)",
                    rusqlite::params![item, id, run_id, ordinal, kind, AT, payload.to_string()],
                )?;
            }
        }
        // The second run's first attempt was replaced, so its stop does not show.
        let attempt =
            json!({ "runId": format!("{id}-r2"), "rootNodeId": "n", "status": "superseded" });
        tx.execute(
            "INSERT INTO orchestration_v2_projection_run_attempts (attempt_id, thread_id, run_id, \
             attempt_ordinal, root_node_id, provider, provider_thread_id, status, payload_json) \
             VALUES (?1 || '-a', ?1, ?1 || '-r2', 1, 'n', 'codex', 'pt', 'superseded', ?2)",
            [id, &attempt.to_string()],
        )?;
        Ok(())
    }

    /// `fork` of `source` of `root`, and what the whole projection shows of it.
    fn forks(tx: &Transaction<'_>) -> Vec<Projected> {
        let from = |thread: &str| json!({ "type": "run", "threadId": thread, "runId": format!("{thread}-r2") });
        thread(tx, "root", Value::Null).unwrap();
        thread(tx, "source", from("root")).unwrap();
        thread(tx, "fork", from("source")).unwrap();
        let whole = projection::snapshot(tx, "fork").unwrap().projection;
        let markers = whole
            .visible_turn_items
            .iter()
            .filter(|row| row.item["type"] == "fork");
        assert_eq!(markers.count(), 2, "root's rows, source's and its own");
        whole.visible_turn_items
    }

    #[test]
    fn a_page_of_a_fork_is_the_whole_projections() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(dir.path()).unwrap();
        db.write::<_, rusqlite::Error>(|tx| {
            let whole = forks(tx);
            let mut read = 0;
            for view in ["messages", "activity"] {
                for cursor in [
                    json!({}),
                    json!({ "afterPosition": 3 }),
                    json!({ "beforePosition": null }),
                    json!({ "beforePosition": 7 }),
                    json!({ "itemId": "root-i2" }),
                    json!({ "itemId": "missing" }),
                ] {
                    let mut options = cursor.as_object().cloned().unwrap_or_default();
                    options.insert("view".into(), json!(view));
                    options.insert("limit".into(), json!(4));
                    let page = page(tx, "fork", &options).unwrap();
                    let expected = TimelineQuery::read(&options).unwrap().select(&whole);
                    let rows = expected.positions.iter().map(|&at| whole[at].clone());
                    assert_eq!(page, expected.value(rows.collect()), "{options:?}");
                    read += expected.positions.len();
                }
            }
            assert!(read > 20, "the pages have rows: {read}");
            assert!(matches!(
                page(tx, "missing", &Map::new()),
                Err(ReadError::NotFound)
            ));
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn a_walk_shows_every_row_and_only_the_items_asked_for() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(dir.path()).unwrap();
        db.write::<_, rusqlite::Error>(|tx| {
            let whole = forks(tx);
            let mut walked = Vec::new();
            let (thread, runs) = walk(
                tx,
                "fork",
                |kind| kind != "command_execution",
                |row, item| walked.push((row.item.id.clone(), item.cloned().map(Arc::new))),
            )
            .unwrap();
            let expected: Vec<_> = whole
                .iter()
                .map(|row| {
                    let asked = row.item["type"] != "command_execution";
                    (row.source_item_id.clone(), asked.then(|| row.item.clone()))
                })
                .collect();
            assert_eq!(walked, expected);
            assert_eq!(thread["id"], "fork");
            assert_eq!(runs.len(), 4, "its own runs only");

            tx.execute(
                "UPDATE orchestration_v2_projection_threads \
                 SET payload_json = json_set(payload_json, '$.deletedAt', ?1)
                 WHERE thread_id = 'fork'",
                [AT],
            )?;
            assert!(matches!(
                walk(tx, "fork", |_| true, |_, _| {}),
                Err(ReadError::NotFound)
            ));
            Ok(())
        })
        .unwrap();
    }
}
