//! A thread's projection as upstream reads it (`ProjectionStore.ts`): `readCanonicalProjection`
//! whole or with the window a bounded snapshot reads (`retainedWindowRows`), `readProjection`
//! for a thread with no fork ancestry, and `getThreadSnapshotWindow` and `getThreadSnapshot`
//! around them.
//!
//! The SQL is upstream's, with its fragments written out and its bound values bound by name,
//! so a row Rust reads is a row upstream reads. Payloads stay as upstream stored them: its
//! encoder wrote them in the schema's field order, so they decode and encode to the same text.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use rusqlite::types::Value as Sql;
use rusqlite::{OptionalExtension, Transaction};
use serde_json::{Map, Value};

use super::js;
use super::visibility::{self, Visibility};
use crate::shell::rows::presented_shell_run_id;

pub type Record = Map<String, Value>;

/// Why a projection cannot be read.
#[derive(Debug)]
pub enum ReadError {
    /// `ProjectionStoreThreadNotFoundError`: no thread, or a deleted one.
    NotFound,
    /// A thread own mode does not read yet, named for the answer.
    Unsupported(&'static str),
    /// `ProjectionStoreReadError`: a stored payload that is not a JSON object.
    Payload,
    Sqlite(rusqlite::Error),
}

impl From<rusqlite::Error> for ReadError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Sqlite(error)
    }
}

/// A row of `visibleTurnItems`.
#[derive(Debug, Clone)]
pub struct Projected {
    pub position: usize,
    pub visibility: &'static str,
    pub source_thread_id: String,
    pub source_item_id: String,
    pub item: Arc<Record>,
}

impl super::paging::HistoryRow for Projected {
    type Item = Record;

    fn position(&self) -> usize {
        self.position
    }

    fn source_thread_id(&self) -> &str {
        &self.source_thread_id
    }

    fn source_item_id(&self) -> &str {
        &self.source_item_id
    }

    fn item(&self) -> &Record {
        &self.item
    }
}

/// `OrchestrationV2ThreadProjection`, `updatedAt` being the thread's.
#[derive(Debug, Clone, Default)]
pub struct Projection {
    pub thread: Record,
    pub runs: Vec<Record>,
    pub attempts: Vec<Record>,
    pub nodes: Vec<Record>,
    pub subagents: Vec<Record>,
    pub provider_sessions: Vec<Record>,
    pub provider_threads: Vec<Record>,
    pub provider_turns: Vec<Record>,
    pub runtime_requests: Vec<Record>,
    pub messages: Vec<Record>,
    pub plans: Vec<Record>,
    pub turn_items: Vec<Arc<Record>>,
    pub checkpoint_scopes: Vec<Record>,
    pub checkpoints: Vec<Record>,
    pub context_handoffs: Vec<Record>,
    pub context_transfers: Vec<Record>,
    pub visible_turn_items: Vec<Projected>,
}

/// A thread snapshot: the projection and the sequence it was read at.
#[derive(Debug)]
pub struct Snapshot {
    pub sequence: i64,
    pub projection: Projection,
}

fn text<'a>(record: &'a Record, key: &str) -> Option<&'a str> {
    record.get(key).and_then(Value::as_str)
}

/// A window of a thread's rows (`ProjectionWindow`) without deferred work: the bounded
/// snapshot's, or a fork source's through the run it was forked from.
#[derive(Debug, Clone)]
struct Window {
    row_limit: i64,
    user_turn_limit: i64,
    /// The newest row the window may show.
    anchor: Option<String>,
    /// A fork source's run, through which the window reads the runs the fork inherited.
    required_run: Option<String>,
    /// Those runs, as JSON.
    fork_runs: String,
    /// The window reads no rows of its own thread.
    suppress_local: bool,
}

/// The window `getThreadSnapshotWindow` reads for `subscribeThread`.
fn snapshot_window_spec() -> Window {
    Window {
        row_limit: super::paging::SNAPSHOT_ROW_LIMIT as i64,
        user_turn_limit: super::paging::MAX_USER_TURNS as i64,
        anchor: None,
        required_run: None,
        fork_runs: "[]".to_owned(),
        suppress_local: false,
    }
}

const DEFERRED_WORK_TYPES: &str = "('command_execution', 'reasoning', 'file_change', \
                                   'file_search', 'web_search', 'dynamic_tool')";

/// `retainedWindowRows`' `eligible`: the items a window may show.
const ELIGIBLE: &str = "
                WITH eligible AS NOT MATERIALIZED (
                  SELECT item.rowid AS item_rowid, item.payload_json, item.ordinal, item.turn_item_id,
                    item.run_id, item.node_id, item.type, item.status, item.inline_work_output,
                    run.status AS run_status,
                    attempt.attempt_id, attempt.status AS attempt_status
                  FROM orchestration_v2_projection_turn_items AS item
                  LEFT JOIN orchestration_v2_projection_runs AS run
                    ON run.run_id = item.run_id
                  LEFT JOIN orchestration_v2_projection_nodes AS node
                    ON :defer = 1 AND node.node_id = item.node_id
                  LEFT JOIN orchestration_v2_projection_run_attempts AS attempt
                    ON :defer = 1 AND attempt.attempt_id = (
                      SELECT attempt_id FROM orchestration_v2_projection_run_attempts
                      WHERE run_id = item.run_id AND root_node_id = COALESCE(node.root_node_id, item.node_id)
                      ORDER BY attempt_ordinal DESC LIMIT 1
                    )
                  WHERE item.thread_id = :thread
                    AND item.ordinal <= COALESCE(
                      (
                        SELECT ordinal
                        FROM orchestration_v2_projection_turn_items
                        WHERE thread_id = :thread
                          AND turn_item_id = :anchor
                        LIMIT 1
                      ),
                      9223372036854775807
                    )
                    AND (
                      :required_run IS NOT NULL
                      OR run.status IS NULL
                      OR run.status <> 'rolled_back'
                    )
                    AND NOT (
                      item.type = 'user_message'
                      AND (
                        COALESCE(run.status IN ('queued', 'cancelled'), 0)
                        OR (
                          run.status = 'rolled_back'
                          AND EXISTS (
                            SELECT 1
                            FROM orchestration_v2_projection_run_attempts AS attempt
                            WHERE attempt.run_id = run.run_id
                              AND attempt.status = 'cancelled'
                          )
                        )
                      )
                      AND json_extract(item.payload_json, '$.inputIntent') = 'queued_turn'
                      AND (run.status = 'queued' OR json_extract(run.payload_json, '$.startedAt') IS NULL)
                    )
                    AND (
                      :required_run IS NULL
                      OR (
                        item.run_id IS NULL
                        AND EXISTS (
                          SELECT 1
                          FROM orchestration_v2_projection_threads AS source_thread
                          WHERE source_thread.thread_id = item.thread_id
                            AND json_extract(source_thread.payload_json, '$.historyOrigin') = 'v1_import'
                        )
                      )
                      OR (
                        run.ordinal <= (
                          SELECT required_run.ordinal
                          FROM orchestration_v2_projection_runs AS required_run
                          WHERE required_run.thread_id = item.thread_id
                            AND required_run.run_id = :required_run
                          LIMIT 1
                        )
                        AND run.run_id IN (SELECT value FROM json_each(:fork_runs))
                      )
                    )
                    AND NOT (
                      item.type = 'run_interrupt_result'
                      AND EXISTS (
                        SELECT 1
                        FROM orchestration_v2_projection_run_attempts AS attempt
                        WHERE attempt.run_id = item.run_id
                          AND attempt.root_node_id = item.node_id
                          AND attempt.status = 'superseded'
                      )
                      AND NOT EXISTS (
                        SELECT 1
                        FROM orchestration_v2_projection_turn_items AS request
                        WHERE request.thread_id = item.thread_id
                          AND request.run_id = item.run_id
                          AND request.type = 'run_interrupt_request'
                      )
                    )
                )";

/// The anchors: where the window's oldest turn starts, and the newest user turn.
const ANCHORS: &str = ", run_starts AS (
                  SELECT start.ordinal, start.type
                  FROM orchestration_v2_projection_runs AS recent_run
                  CROSS JOIN eligible AS start ON start.item_rowid = (
                    SELECT first_input.rowid
                    FROM orchestration_v2_projection_turn_items AS first_input
                    WHERE first_input.run_id = recent_run.run_id
                      AND first_input.type IN ('user_message', 'notification')
                    ORDER BY first_input.ordinal
                    LIMIT 1
                  )
                  WHERE recent_run.thread_id = :thread
                    AND recent_run.ordinal <= COALESCE(
                      (
                        SELECT anchor_run.ordinal
                        FROM orchestration_v2_projection_turn_items AS anchor_item
                        JOIN orchestration_v2_projection_runs AS anchor_run
                          ON anchor_run.run_id = anchor_item.run_id
                        WHERE anchor_item.thread_id = :thread
                          AND anchor_item.turn_item_id = :anchor
                        LIMIT 1
                      ),
                      9223372036854775807
                    )
                    AND :user_turn_limit IS NOT NULL
                  ORDER BY recent_run.ordinal DESC
                  LIMIT :raw_turns
                ), turn_anchors AS (
                  SELECT ordinal, payload_json
                  FROM (
                    SELECT ordinal, payload_json
                    FROM eligible
                    WHERE type = 'user_message'
                      AND json_extract(payload_json, '$.inputIntent') IN ('turn_start', 'queued_turn')
                      AND :user_turn_limit IS NOT NULL
                    ORDER BY ordinal DESC
                    LIMIT :raw_turns
                  )
                  UNION ALL
                  SELECT ordinal, NULL FROM run_starts WHERE type = 'notification'
                  ORDER BY ordinal DESC
                  LIMIT :raw_turns
                ), user_anchors AS (
                  SELECT ordinal
                  FROM turn_anchors
                  WHERE json_extract(payload_json, '$.createdBy') = 'user'
                  ORDER BY ordinal DESC
                  LIMIT :user_turns
                ), boundary AS (
                  SELECT CASE
                    WHEN COUNT(*) >= :user_turns THEN MIN(ordinal)
                    WHEN (SELECT COUNT(*) FROM turn_anchors) >= :raw_turns
                      THEN (SELECT MIN(ordinal) FROM turn_anchors)
                    ELSE 0
                  END AS ordinal
                  FROM user_anchors
                )
                SELECT ordinal, (SELECT MAX(ordinal) FROM user_anchors) AS latest FROM boundary";

/// The rows the window keeps, `retained`, with the folded work beside them.
fn retained() -> String {
    format!("{}{RETAINED_ROWS}", retained_rows())
}

/// `retainedWindowRows`: the common table expressions that end with `retained`.
fn retained_rows() -> String {
    format!(
        "{ELIGIBLE}, blocked_runs AS MATERIALIZED (
                  SELECT DISTINCT run_id FROM orchestration_v2_projection_turn_items
                  WHERE thread_id = :thread AND run_id IS NOT NULL
                    AND :defer = 1
                    AND run_id IN (
                      SELECT run_id FROM eligible
                      WHERE ordinal >= :work_start AND run_id IS NOT NULL
                        AND (run_status = 'completed' OR attempt_status = 'superseded')
                    )
                    AND (type IN ('run_interrupt_request', 'run_interrupt_result')
                      OR (type = 'error' AND status = 'failed' AND parent_item_id IS NULL))
                ), work_segments AS (
                  SELECT item_rowid, ordinal, turn_item_id, run_id, type, attempt_id,
                    MAX(CASE WHEN type = 'user_message' THEN ordinal ELSE 0 END)
                      OVER (PARTITION BY run_id ORDER BY ordinal) AS segment,
                    CASE WHEN status = 'completed' AND (run_status = 'completed' OR attempt_status = 'superseded')
                      AND type IN {DEFERRED_WORK_TYPES}
                      AND inline_work_output = 0
                      AND run_id NOT IN (SELECT run_id FROM blocked_runs)
                      THEN 1 ELSE 0 END AS can_defer
                  FROM eligible AS item
                  WHERE :defer = 1
                    AND :has_latest = 1
                    AND ordinal >= :work_start
                ), deferred_work AS (
                  SELECT run_id, segment, attempt_id, MIN(ordinal) AS first_ordinal,
                    MAX(ordinal) AS last_ordinal, COUNT(*) AS item_count
                  FROM work_segments WHERE can_defer = 1
                  GROUP BY run_id, segment, attempt_id HAVING COUNT(*) > :inline_work_limit
                ), window_items AS NOT MATERIALIZED (
                  SELECT item_rowid, ordinal, turn_item_id, run_id, type
                  FROM eligible WHERE :defer = 0
                    OR :no_latest = 1
                  UNION ALL
                  SELECT item.item_rowid, item.ordinal, item.turn_item_id, item.run_id, item.type
                  FROM work_segments item LEFT JOIN deferred_work deferred
                    ON deferred.run_id = item.run_id AND deferred.segment = item.segment
                    AND deferred.attempt_id IS item.attempt_id
                  WHERE item.can_defer = 0 OR deferred.run_id IS NULL OR item.ordinal = deferred.first_ordinal
                ), latest_user_turn AS (
                  SELECT COUNT(*) AS row_count
                  FROM (
                    SELECT 1
                    FROM window_items
                    WHERE ordinal >= :latest
                    LIMIT :max_turn_items_plus_one
                  )
                ), selected AS (
                  SELECT item_rowid, ordinal, turn_item_id, run_id, type
                  FROM window_items
                  WHERE ordinal >= :boundary
                  ORDER BY ordinal DESC, turn_item_id DESC
                  LIMIT CASE
                    WHEN :row_limit = 0 THEN 0
                    WHEN :long_turn = 1 THEN :row_limit
                    WHEN (SELECT row_count FROM latest_user_turn)
                      BETWEEN 1 AND :max_turn_items
                      THEN :turn_row_limit
                    ELSE :row_limit
                  END
                ), retained AS MATERIALIZED (
                  SELECT item_rowid, ordinal, turn_item_id FROM selected
                  UNION
                  SELECT request.rowid AS item_rowid, request.ordinal, request.turn_item_id
                  FROM orchestration_v2_projection_turn_items AS request
                  WHERE request.run_id IN (
                      SELECT run_id FROM selected
                      WHERE type = 'run_interrupt_result' AND run_id IS NOT NULL
                    )
                    AND request.type = 'run_interrupt_request'
                  UNION
                  SELECT latest.item_rowid, latest.ordinal, latest.turn_item_id
                  FROM (
                    SELECT rowid AS item_rowid, ordinal, turn_item_id
                    FROM orchestration_v2_projection_turn_items
                    WHERE thread_id = :thread
                      AND :anchor IS NULL
                      AND :required_run IS NULL
                    ORDER BY ordinal DESC, turn_item_id DESC
                    LIMIT 1
                  ) AS latest
                  ORDER BY ordinal ASC, turn_item_id ASC
                )"
    )
}

/// The retained rows' items, with the folded work beside them.
const RETAINED_ROWS: &str = "
                SELECT item.payload_json, tail.turn_item_id AS work_last_id,
                  deferred.last_ordinal AS work_last_ordinal, deferred.item_count AS work_item_count
                FROM retained
                CROSS JOIN orchestration_v2_projection_turn_items AS item
                  ON item.rowid = retained.item_rowid
                LEFT JOIN deferred_work deferred ON deferred.run_id = item.run_id
                  AND deferred.first_ordinal = item.ordinal
                LEFT JOIN orchestration_v2_projection_turn_items tail
                  ON tail.turn_item_id = (
                    SELECT turn_item_id FROM orchestration_v2_projection_turn_items
                    WHERE thread_id = item.thread_id AND ordinal = deferred.last_ordinal
                    ORDER BY turn_item_id DESC LIMIT 1
                  )
                ORDER BY retained.ordinal ASC, retained.turn_item_id ASC";

/// Binds the named parameters a statement uses out of `values`.
fn bind(
    statement: &mut rusqlite::CachedStatement<'_>,
    values: &[(&str, Sql)],
) -> rusqlite::Result<()> {
    for index in 1..=statement.parameter_count() {
        let name = statement.parameter_name(index).ok_or_else(|| {
            rusqlite::Error::InvalidParameterName(format!("anonymous parameter at index {index}"))
        })?;
        let value = values
            .iter()
            .find(|(key, _)| *key == name)
            .map(|(_, value)| value)
            .ok_or_else(|| {
                rusqlite::Error::InvalidParameterName(format!("missing binding for {name}"))
            })?;
        statement.raw_bind_parameter(index, value)?;
    }
    Ok(())
}

/// The first column of each row, as text.
fn texts(
    transaction: &Transaction<'_>,
    sql: &str,
    values: &[(&str, Sql)],
) -> rusqlite::Result<Vec<String>> {
    let mut statement = transaction.prepare_cached(sql)?;
    bind(&mut statement, values)?;
    let mut rows = statement.raw_query();
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        out.push(row.get(0)?);
    }
    Ok(out)
}

fn records(
    transaction: &Transaction<'_>,
    sql: &str,
    values: &[(&str, Sql)],
) -> Result<Vec<Record>, ReadError> {
    texts(transaction, sql, values)?
        .iter()
        .map(|payload| js::parse_object(payload).ok_or(ReadError::Payload))
        .collect()
}

/// `nullableStringField`.
fn string_field(record: &Record, key: &str) -> Option<String> {
    match record.get(key)? {
        Value::Null => None,
        Value::String(text) => Some(text.clone()),
        Value::Bool(value) => Some(value.to_string()),
        Value::Number(number) => Some(number.to_string()),
        other => Some(js::stringify(other)),
    }
}

/// `inheritedRunFork`: the thread and run whose history the thread shows. Side chats show
/// only their own rows.
pub(super) fn inherited_fork(thread: &Record) -> Option<(String, String)> {
    let forked = thread.get("forkedFrom")?;
    if forked.get("type").and_then(Value::as_str) != Some("run")
        || thread
            .get("lineage")
            .and_then(|lineage| lineage.get("sideChat"))
            == Some(&Value::Bool(true))
    {
        return None;
    }
    Some((
        forked.get("threadId")?.as_str()?.to_owned(),
        forked.get("runId")?.as_str()?.to_owned(),
    ))
}

/// `getForkSourceRunIds`: the source runs a fork inherited, as JSON.
pub fn fork_source_run_ids(
    transaction: &Transaction<'_>,
    thread_id: &str,
) -> rusqlite::Result<String> {
    let ids: Option<String> = transaction
        .prepare_cached(
            "SELECT COALESCE(fork.fork_run_ids_json, (
                SELECT json_group_array(run.run_id)
                FROM orchestration_v2_projection_runs AS run
                WHERE run.thread_id = json_extract(fork.payload_json, '$.forkedFrom.threadId')
                  AND run.ordinal <= (
                    SELECT ordinal FROM orchestration_v2_projection_runs
                    WHERE run_id = json_extract(fork.payload_json, '$.forkedFrom.runId')
                  )
                  AND NOT COALESCE(
                    run.status = 'rolled_back' AND julianday(run.completed_at) < julianday(fork.created_at), 0
                  )
              )) AS run_ids
              FROM orchestration_v2_projection_threads AS fork WHERE fork.thread_id = ?1",
        )?
        .query_row([thread_id], |row| row.get(0))
        .optional()?
        .flatten();
    Ok(ids.unwrap_or_else(|| "[]".to_owned()))
}

/// `readProjection`: `readCanonicalProjection`, and for a fork its source's history before its
/// own rows; with a window, the bounded snapshot's.
fn read_projection(
    transaction: &Transaction<'_>,
    thread_id: &str,
    window: Option<&Window>,
    seen: &HashSet<String>,
) -> Result<Projection, ReadError> {
    let thread_payload: Option<String> = transaction
        .prepare_cached(
            "SELECT payload_json FROM orchestration_v2_projection_threads \
             WHERE thread_id = ?1 LIMIT 1",
        )?
        .query_row([thread_id], |row| row.get(0))
        .optional()?;
    let Some(thread_payload) = thread_payload else {
        return Err(ReadError::NotFound);
    };
    let thread = js::parse_object(&thread_payload).ok_or(ReadError::Payload)?;
    let base = vec![(":thread", Sql::Text(thread_id.to_owned()))];
    let local_window = window.map(|window| {
        let mut local = window.clone();
        if window.suppress_local {
            local.row_limit = 0;
            local.anchor = None;
        }
        local
    });
    let mut projection = match &local_window {
        Some(window) => read_window(transaction, thread_id, window, thread)?,
        None => read_whole(transaction, &base, thread)?,
    };
    projection.messages = sort_messages(
        std::mem::take(&mut projection.messages),
        &projection.turn_items,
    );
    let local = local_visible(&projection);
    let Some((source_id, source_run)) =
        inherited_fork(&projection.thread).filter(|(source, _)| !seen.contains(source))
    else {
        projection.visible_turn_items = local;
        return Ok(projection);
    };
    // Unanchored local pages that fill the window come first, before inherited turns count.
    if let Some(window) = &local_window
        && window.row_limit > 0
        && projection.turn_items.len() as i64 >= window.row_limit
        && !projection
            .turn_items
            .iter()
            .any(|item| super::paging::is_user_turn(&**item))
    {
        projection.visible_turn_items = local;
        return Ok(projection);
    }
    let inherited_runs = fork_source_run_ids(transaction, thread_id)?;
    let source_window = match window {
        None => None,
        Some(window) => {
            let anchor = fork_anchor(transaction, &source_id, &source_run)?;
            Some(Window {
                row_limit: window.row_limit,
                user_turn_limit: window.user_turn_limit,
                suppress_local: anchor.is_none(),
                anchor,
                required_run: Some(source_run.clone()),
                fork_runs: inherited_runs.clone(),
            })
        }
    };
    // Filled local pages need only the inherited count for cursor positions.
    if let (Some(window), Some(source_window)) = (window, &source_window)
        && seen.is_empty()
        && local
            .iter()
            .filter(|row| super::paging::is_user_turn(&*row.item))
            .count() as i64
            >= window
                .user_turn_limit
                .max(super::paging::MAX_USER_TURNS as i64)
    {
        let mut counted = source_window.clone();
        if counted.suppress_local {
            counted.row_limit = 0;
        }
        let mut values = window_values(transaction, &source_id, &counted)?;
        values.push((":source_run", Sql::Text(source_run.clone())));
        let mut statement = transaction.prepare_cached(&format!(
            "{}
            SELECT CASE
              WHEN json_extract(source.payload_json, '$.forkedFrom.type') = 'run' THEN NULL
              WHEN NOT EXISTS (
                SELECT 1 FROM orchestration_v2_projection_runs
                WHERE thread_id = source.thread_id AND run_id = :source_run
              ) THEN 0
              ELSE (SELECT COUNT(*) FROM retained)
            END AS inherited_rows
            FROM orchestration_v2_projection_threads AS source
            WHERE source.thread_id = :thread",
            retained_rows()
        ))?;
        bind(&mut statement, &values)?;
        let mut rows = statement.raw_query();
        let count: Option<i64> = match rows.next()? {
            Some(row) => row.get(0)?,
            None => None,
        };
        if let Some(count) = count {
            projection.visible_turn_items = with_inherited(
                &projection,
                &source_id,
                &source_run,
                Vec::new(),
                count as usize,
            );
            return Ok(projection);
        }
    }
    let mut seen = seen.clone();
    seen.insert(thread_id.to_owned());
    let source = read_projection(transaction, &source_id, source_window.as_ref(), &seen)?;
    let inherited = through_run(&source, &source_run, &inherited_runs);
    projection.visible_turn_items =
        with_inherited(&projection, &source_id, &source_run, inherited, 0);
    Ok(projection)
}

/// The newest source row a fork's window may show: the last item of the last source run
/// through the fork's that has items, else the newest imported row.
fn fork_anchor(
    transaction: &Transaction<'_>,
    source_id: &str,
    source_run: &str,
) -> rusqlite::Result<Option<String>> {
    transaction
        .prepare_cached(
            "WITH fork_run AS (
                SELECT ordinal
                FROM orchestration_v2_projection_runs
                WHERE thread_id = :source
                  AND run_id = :run
                LIMIT 1
              ), fork_boundary AS (
                SELECT (
                  SELECT item.ordinal
                  FROM orchestration_v2_projection_turn_items AS item
                  WHERE item.run_id = run.run_id
                  ORDER BY item.ordinal DESC
                  LIMIT 1
                ) AS ordinal
                FROM orchestration_v2_projection_runs AS run
                WHERE run.thread_id = :source
                  AND run.ordinal <= (SELECT ordinal FROM fork_run)
                  AND EXISTS (
                    SELECT 1
                    FROM orchestration_v2_projection_turn_items AS item
                    WHERE item.run_id = run.run_id
                    LIMIT 1
                  )
                ORDER BY run.ordinal DESC
                LIMIT 1
              ), effective_boundary AS (
                SELECT COALESCE(
                  (SELECT ordinal FROM fork_boundary),
                  (
                    SELECT ordinal
                    FROM orchestration_v2_projection_turn_items
                    WHERE thread_id = :source
                      AND run_id IS NULL
                      AND json_extract(payload_json, '$.historyOrigin') = 'v1_import'
                    ORDER BY ordinal DESC, turn_item_id DESC
                    LIMIT 1
                  ),
                  -1
                ) AS ordinal
              )
              SELECT turn_item_id
              FROM orchestration_v2_projection_turn_items
              WHERE thread_id = :source
                AND ordinal <= COALESCE(
                  (SELECT ordinal FROM effective_boundary),
                  -1
                )
              ORDER BY ordinal DESC, turn_item_id DESC
              LIMIT 1",
        )?
        .query_row(
            rusqlite::named_params! { ":source": source_id, ":run": source_run },
            |row| row.get(0),
        )
        .optional()
}

/// `visibleTurnItemsThroughRun`: the source's rows a fork shows, its own inherited rows first.
pub(super) fn through_run(
    source: &Projection,
    source_run: &str,
    inherited_runs: &str,
) -> Vec<Projected> {
    let Some(run) = source
        .runs
        .iter()
        .find(|run| text(run, "id") == Some(source_run))
    else {
        return Vec::new();
    };
    let source_ordinal = run.get("ordinal").and_then(Value::as_i64).unwrap_or(0);
    let members: HashSet<String> = serde_json::from_str(inherited_runs).unwrap_or_default();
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
    let source_thread = text(&source.thread, "id").unwrap_or_default();
    let imported = text(&source.thread, "historyOrigin") == Some("v1_import");
    let visibility = inherited_visibility(source);
    let mut rows: Vec<Projected> = source
        .visible_turn_items
        .iter()
        .filter(|row| {
            text(&row.item, "threadId") != Some(source_thread)
                || text(&row.item, "type") == Some("fork")
        })
        .map(|row| Projected {
            visibility: "inherited",
            ..row.clone()
        })
        .collect();
    rows.extend(
        source
            .turn_items
            .iter()
            .filter(|item| {
                visibility.is_visible(visibility_item(item))
                    && match text(item, "runId") {
                        None => imported,
                        Some(run) => ordinals
                            .get(run)
                            .is_some_and(|ordinal| *ordinal <= source_ordinal),
                    }
            })
            .map(|item| Projected {
                position: 0,
                visibility: "inherited",
                source_thread_id: text(item, "threadId").unwrap_or_default().to_owned(),
                source_item_id: text(item, "id").unwrap_or_default().to_owned(),
                item: item.clone(),
            }),
    );
    rows
}

/// `createInheritedTurnItemVisibility`: rewinds after the fork do not hide inherited rows,
/// while a rewound run's cancelled input stays hidden.
fn inherited_visibility(source: &Projection) -> Visibility {
    let cancelled: HashSet<&str> = source
        .attempts
        .iter()
        .filter(|attempt| text(attempt, "status") == Some("cancelled"))
        .filter_map(|attempt| text(attempt, "runId"))
        .collect();
    Visibility::new(
        source.runs.iter().filter_map(|run| {
            let id = text(run, "id").unwrap_or_default();
            let status = text(run, "status").unwrap_or_default();
            let status = match status {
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
        source.turn_items.iter().map(|item| visibility_item(item)),
    )
}

/// `makeForkMarkerTurnItem`: the row between a fork's inherited history and its own.
pub(super) fn fork_marker(thread: &Record, source_id: &str, source_run: &str) -> Record {
    let id = text(thread, "id").unwrap_or_default();
    let created = thread.get("createdAt").cloned().unwrap_or(Value::Null);
    let mut marker = Record::new();
    for (key, value) in [
        ("id", Value::from(format!("turn-item:fork:{id}"))),
        ("threadId", Value::from(id)),
        ("runId", Value::Null),
        ("nodeId", Value::Null),
        ("providerTurnId", Value::Null),
        ("nativeItemRef", Value::Null),
        ("parentItemId", Value::Null),
        ("ordinal", Value::from(0)),
        ("status", Value::from("completed")),
        ("title", Value::from("Forked from conversation")),
        ("startedAt", Value::Null),
        ("completedAt", created.clone()),
        ("updatedAt", created),
        ("type", Value::from("fork")),
        (
            "source",
            serde_json::json!({ "type": "run", "threadId": source_id, "runId": source_run }),
        ),
        ("targetThreadId", Value::from(id)),
    ] {
        marker.insert(key.to_owned(), value);
    }
    marker
}

/// `buildVisibleTurnItems` for a fork: the inherited rows, the marker, then its own rows,
/// numbered from `offset`.
fn with_inherited(
    projection: &Projection,
    source_id: &str,
    source_run: &str,
    inherited: Vec<Projected>,
    offset: usize,
) -> Vec<Projected> {
    let marker = fork_marker(&projection.thread, source_id, source_run);
    let mut rows = inherited;
    rows.push(Projected {
        position: 0,
        visibility: "synthetic",
        source_thread_id: source_id.to_owned(),
        source_item_id: text(&marker, "id").unwrap_or_default().to_owned(),
        item: Arc::new(marker),
    });
    rows.extend(local_visible(projection));
    for (position, row) in rows.iter_mut().enumerate() {
        row.position = position + offset;
    }
    rows
}

fn read_whole(
    transaction: &Transaction<'_>,
    base: &[(&str, Sql)],
    thread: Record,
) -> Result<Projection, ReadError> {
    let read = |sql: &str| records(transaction, sql, base);
    Ok(Projection {
        turn_items: read(
            "SELECT payload_json FROM orchestration_v2_projection_turn_items \
             WHERE thread_id = :thread ORDER BY ordinal ASC, turn_item_id ASC",
        )?
        .into_iter()
        .map(Arc::new)
        .collect(),
        runs: read(
            "SELECT payload_json FROM orchestration_v2_projection_runs \
             WHERE thread_id = :thread ORDER BY ordinal ASC",
        )?,
        attempts: read(
            "SELECT payload_json FROM orchestration_v2_projection_run_attempts \
             WHERE thread_id = :thread ORDER BY run_id ASC, attempt_ordinal ASC",
        )?,
        nodes: read(
            "SELECT payload_json FROM orchestration_v2_projection_nodes AS node \
             WHERE node.thread_id = :thread \
             ORDER BY COALESCE(node.started_at, ''), node.node_id ASC",
        )?,
        subagents: read(
            "SELECT payload_json FROM orchestration_v2_projection_subagents AS subagent \
             WHERE thread_id = :thread ORDER BY COALESCE(started_at, ''), subagent_id ASC",
        )?,
        provider_sessions: read(
            "SELECT sessions.payload_json \
             FROM orchestration_v2_projection_provider_sessions AS sessions \
             INNER JOIN orchestration_v2_projection_provider_session_bindings AS bindings \
               ON bindings.provider_session_id = sessions.provider_session_id \
             WHERE bindings.thread_id = :thread \
             ORDER BY sessions.updated_at ASC, sessions.provider_session_id ASC",
        )?,
        provider_threads: read(
            "SELECT payload_json FROM orchestration_v2_projection_provider_threads \
             WHERE (thread_id = :thread \
               OR owner_node_id IN ( \
                 SELECT owner.node_id \
                 FROM orchestration_v2_projection_provider_threads AS owned \
                   INDEXED BY orchestration_v2_projection_provider_threads_owner_idx \
                 CROSS JOIN orchestration_v2_projection_nodes AS owner \
                   ON owner.node_id = owned.owner_node_id \
                 WHERE owned.owner_node_id IS NOT NULL AND owner.thread_id = :thread) \
               OR provider_thread_id IN ( \
                 SELECT provider_thread_id FROM orchestration_v2_projection_subagents \
                 WHERE thread_id = :thread AND provider_thread_id IS NOT NULL)) \
             ORDER BY COALESCE(first_run_ordinal, 0), provider_thread_id ASC",
        )?,
        provider_turns: read(
            "SELECT payload_json FROM orchestration_v2_projection_provider_turns \
             WHERE thread_id = :thread ORDER BY provider_thread_id ASC, ordinal ASC",
        )?,
        runtime_requests: read(
            "SELECT payload_json FROM orchestration_v2_projection_runtime_requests \
             WHERE thread_id = :thread ORDER BY created_at ASC, runtime_request_id ASC",
        )?,
        messages: read(
            "SELECT payload_json FROM orchestration_v2_projection_messages \
             WHERE thread_id = :thread ORDER BY created_at ASC, message_id ASC",
        )?,
        plans: read(
            "SELECT payload_json FROM orchestration_v2_projection_plans \
             WHERE thread_id = :thread ORDER BY plan_id ASC",
        )?,
        checkpoint_scopes: read(
            "SELECT payload_json FROM orchestration_v2_projection_checkpoint_scopes \
             WHERE thread_id = :thread ORDER BY ordinal_within_parent ASC, scope_id ASC",
        )?,
        checkpoints: read(
            "SELECT payload_json FROM orchestration_v2_projection_checkpoints \
             WHERE thread_id = :thread ORDER BY scope_id ASC, ordinal_within_scope ASC",
        )?,
        context_handoffs: read(
            "SELECT payload_json FROM orchestration_v2_projection_context_handoffs \
             WHERE thread_id = :thread ORDER BY rowid ASC",
        )?,
        context_transfers: read(
            "SELECT payload_json FROM orchestration_v2_projection_context_transfers \
             WHERE (source_thread_id = :thread OR target_thread_id = :thread) ORDER BY rowid ASC",
        )?,
        thread,
        visible_turn_items: Vec::new(),
    })
}

const TODO_LIST_OF_SETTLED_RUN: &str = "(
      plan.kind = 'todo_list' AND plan.run_id IS NOT NULL AND NOT EXISTS (
        SELECT 1 FROM orchestration_v2_projection_runs AS todo_run
          INDEXED BY orchestration_v2_projection_runs_run_status_idx
        WHERE todo_run.run_id = plan.run_id
          AND todo_run.status IN ('queued','preparing','starting','running','waiting')
      ))";

fn read_window(
    transaction: &Transaction<'_>,
    thread_id: &str,
    window: &Window,
    thread: Record,
) -> Result<Projection, ReadError> {
    let values = window_values(transaction, thread_id, window)?;
    // No work folds in this window, so every row is the item as stored.
    let turn_items: Vec<Arc<Record>> = records(transaction, &retained(), &values)?
        .into_iter()
        .map(Arc::new)
        .collect();
    read_window_records(transaction, thread_id, window, thread, turn_items)
}

/// What `retainedWindowRows` binds: the window, and the boundary and newest user turn its
/// anchors find.
fn window_values(
    transaction: &Transaction<'_>,
    thread_id: &str,
    window: &Window,
) -> rusqlite::Result<Vec<(&'static str, Sql)>> {
    let mut values: Vec<(&str, Sql)> = vec![
        (":thread", Sql::Text(thread_id.to_owned())),
        (
            ":anchor",
            window.anchor.clone().map_or(Sql::Null, Sql::Text),
        ),
        (
            ":required_run",
            window.required_run.clone().map_or(Sql::Null, Sql::Text),
        ),
        (":fork_runs", Sql::Text(window.fork_runs.clone())),
        (":defer", Sql::Integer(0)),
        (":user_turn_limit", Sql::Integer(window.user_turn_limit)),
        (
            ":raw_turns",
            Sql::Integer(super::paging::MAX_RAW_TURNS as i64 + 2),
        ),
        (":user_turns", Sql::Integer(window.user_turn_limit + 2)),
    ];
    let (boundary, latest): (i64, Option<i64>) = {
        let mut statement = transaction.prepare_cached(&format!("{ELIGIBLE}{ANCHORS}"))?;
        bind(&mut statement, &values)?;
        let mut rows = statement.raw_query();
        let row = rows.next()?.ok_or(rusqlite::Error::QueryReturnedNoRows)?;
        (row.get(0)?, row.get(1)?)
    };
    // Without deferred work, the window starts at the boundary.
    values.extend([
        (":work_start", Sql::Integer(boundary.max(0))),
        (":has_latest", Sql::Integer(i64::from(latest.is_some()))),
        (":no_latest", Sql::Integer(i64::from(latest.is_none()))),
        (
            ":inline_work_limit",
            Sql::Integer(super::paging::INLINE_WORK_ITEM_LIMIT as i64),
        ),
        (":latest", latest.map_or(Sql::Null, Sql::Integer)),
        (
            ":max_turn_items_plus_one",
            Sql::Integer(super::paging::MAX_TURN_ITEMS as i64 + 1),
        ),
        (":boundary", Sql::Integer(boundary)),
        (":row_limit", Sql::Integer(window.row_limit)),
        (":long_turn", Sql::Integer(0)),
        (
            ":max_turn_items",
            Sql::Integer(super::paging::MAX_TURN_ITEMS as i64),
        ),
        (
            ":turn_row_limit",
            Sql::Integer(super::paging::TURN_SNAPSHOT_ROW_LIMIT as i64),
        ),
    ]);
    Ok(values)
}

/// The window's other records, for the rows it kept.
fn read_window_records(
    transaction: &Transaction<'_>,
    thread_id: &str,
    window: &Window,
    thread: Record,
    turn_items: Vec<Arc<Record>>,
) -> Result<Projection, ReadError> {
    let cohort = |key: &str| {
        let ids: Vec<String> = turn_items
            .iter()
            .filter_map(|item| string_field(item, key))
            .collect();
        #[expect(
            clippy::expect_used,
            reason = "Only a vector of strings is encoded into memory"
        )]
        serde_json::to_string(&ids).expect("strings encode")
    };
    let run_ids = cohort("runId");
    let thread_value = Sql::Text(thread_id.to_owned());
    let node_ids = {
        let nodes = texts(
            transaction,
            "WITH RECURSIVE retained(node_id) AS (
              SELECT value FROM json_each(:item_nodes)
              UNION
              SELECT node_id FROM orchestration_v2_projection_nodes AS live
                INDEXED BY orchestration_v2_projection_nodes_live_idx
              WHERE thread_id = :thread AND status IN ('pending','starting','running','waiting')
                AND NOT (
      live.kind = 'todo_list' AND live.run_id IS NOT NULL AND NOT EXISTS (
        SELECT 1 FROM orchestration_v2_projection_runs AS todo_run
          INDEXED BY orchestration_v2_projection_runs_run_status_idx
        WHERE todo_run.run_id = live.run_id
          AND todo_run.status IN ('queued','preparing','starting','running','waiting')
      ))
              UNION
              SELECT root_node_id FROM orchestration_v2_projection_run_attempts
              WHERE thread_id = :thread AND (
                status IN ('pending','starting','running','waiting')
                OR run_id IN (SELECT value FROM json_each(:runs))
                OR run_id = :required_run)
              UNION
              SELECT json_extract(payload_json, '$.rootNodeId') FROM orchestration_v2_projection_runs
              WHERE thread_id = :thread AND (
                status IN ('queued','preparing','starting','running','waiting')
                OR run_id IN (SELECT value FROM json_each(:runs))
                OR run_id = :required_run)
              UNION
              SELECT node_id FROM orchestration_v2_projection_runtime_requests
              WHERE thread_id = :thread AND status IN ('pending','waiting')
              UNION
              SELECT parent_node_id FROM orchestration_v2_projection_subagents
              WHERE thread_id = :thread AND status IN ('pending','starting','running','waiting')
              UNION
              SELECT node_id FROM orchestration_v2_projection_provider_turns
              WHERE thread_id = :thread AND status IN ('starting','running','waiting')
              UNION
              SELECT parent.parent_node_id FROM orchestration_v2_projection_nodes AS parent
              INNER JOIN retained ON parent.node_id = retained.node_id
              WHERE parent.thread_id = :thread AND parent.parent_node_id IS NOT NULL
            )
            SELECT retained.node_id
            FROM retained
            LEFT JOIN orchestration_v2_projection_nodes AS node
              ON node.node_id = retained.node_id AND node.thread_id = :thread
            WHERE retained.node_id IS NOT NULL
            ORDER BY COALESCE(node.started_at, ''), retained.node_id ASC",
            &[
                (":item_nodes", Sql::Text(cohort("nodeId"))),
                (":thread", thread_value.clone()),
                (":runs", Sql::Text(run_ids.clone())),
                (
                    ":required_run",
                    window.required_run.clone().map_or(Sql::Null, Sql::Text),
                ),
            ],
        )?;
        #[expect(
            clippy::expect_used,
            reason = "Only a vector of strings is encoded into memory"
        )]
        serde_json::to_string(&nodes).expect("strings encode")
    };
    let latest_todo_list: Option<(String, String, Option<String>, String)> = {
        let mut statement = transaction.prepare_cached(
            "WITH latest_owner AS MATERIALIZED (
                  SELECT plan.plan_id, owner.run_id, owner.provider_thread_id
                  FROM orchestration_v2_projection_plans AS plan
                  INNER JOIN orchestration_v2_projection_runs AS owner
                    ON owner.thread_id = plan.thread_id AND owner.run_id = plan.run_id
                  WHERE plan.thread_id = :thread
                    AND plan.kind = 'todo_list' AND plan.status <> 'superseded'
                  ORDER BY owner.ordinal DESC, plan.plan_id DESC
                  LIMIT 1
                )
                SELECT COALESCE(CASE WHEN EXISTS (
                  SELECT 1 FROM orchestration_v2_projection_plans
                  WHERE thread_id = :thread AND run_id = owner.run_id
                    AND kind = 'todo_list' AND status <> 'superseded'
                    AND plan_id <> owner.plan_id
                ) THEN (
                  SELECT plan.plan_id
                  FROM orchestration_v2_projection_turn_items AS item
                  CROSS JOIN orchestration_v2_projection_plans AS plan
                    ON plan.plan_id = json_extract(item.payload_json, '$.planId')
                  WHERE item.run_id = owner.run_id AND item.thread_id = :thread
                    AND item.type = 'todo_list'
                    AND plan.run_id = owner.run_id AND plan.thread_id = :thread
                    AND plan.kind = 'todo_list' AND plan.status <> 'superseded'
                  ORDER BY item.ordinal DESC
                  LIMIT 1
                ) END, owner.plan_id) AS plan_id, owner.run_id, owner.provider_thread_id,
                (
                  SELECT MAX(plan_id) FROM orchestration_v2_projection_plans
                  WHERE thread_id = :thread AND run_id = owner.run_id
                ) AS last_plan_id
                FROM latest_owner AS owner",
        )?;
        bind(&mut statement, &[(":thread", thread_value.clone())])?;
        let mut rows = statement.raw_query();
        match rows.next()? {
            Some(row) => Some((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            None => None,
        }
    };
    let todo_plan = latest_todo_list
        .as_ref()
        .map_or(Sql::Null, |todo| Sql::Text(todo.0.clone()));
    let todo_run = latest_todo_list
        .as_ref()
        .map_or(Sql::Null, |todo| Sql::Text(todo.1.clone()));
    let todo_provider_thread = latest_todo_list
        .as_ref()
        .and_then(|todo| todo.2.clone())
        .map_or(Sql::Null, Sql::Text);
    let todo_last_plan = latest_todo_list
        .as_ref()
        .map_or(Sql::Null, |todo| Sql::Text(todo.3.clone()));
    let cohort_values = [
        (":thread", thread_value),
        (":runs", Sql::Text(run_ids)),
        (":nodes", Sql::Text(node_ids)),
        (":provider_threads", Sql::Text(cohort("providerThreadId"))),
        (":provider_turns", Sql::Text(cohort("providerTurnId"))),
        (":messages", Sql::Text(cohort("messageId"))),
        (":plans", Sql::Text(cohort("planId"))),
        (":checkpoints", Sql::Text(cohort("checkpointId"))),
        (":handoffs", Sql::Text(cohort("contextHandoffId"))),
        (
            ":required_run",
            window.required_run.clone().map_or(Sql::Null, Sql::Text),
        ),
        (":todo_plan", todo_plan),
        (":todo_run", todo_run),
        (":todo_provider_thread", todo_provider_thread),
        (":todo_last_plan", todo_last_plan),
    ];
    let read = |sql: &str| records(transaction, sql, &cohort_values);
    // The shell's latest run stays even when its items are outside the newest window.
    let presented = if window.anchor.is_none() && window.required_run.is_none() {
        format!("OR run_id = {}", presented_shell_run_id(":thread"))
    } else {
        String::new()
    };
    Ok(Projection {
        runs: read(&format!(
            "SELECT payload_json FROM orchestration_v2_projection_runs
            WHERE thread_id = :thread
              AND (status IN ('queued','preparing','starting','running','waiting')
                OR run_id IN (SELECT value FROM json_each(:runs))
                OR run_id = :required_run
                {presented}
                OR run_id = :todo_run
                OR run_id = (
                  SELECT run_id FROM orchestration_v2_projection_runs
                  WHERE thread_id = :thread
                    AND provider_thread_id IS NOT NULL
                    AND json_extract(payload_json, '$.startedAt') IS NOT NULL
                    AND :todo_plan IS NOT NULL
                  ORDER BY ordinal DESC
                  LIMIT 1
                ))
            ORDER BY ordinal ASC"
        ))?,
        attempts: read(
            "SELECT payload_json FROM orchestration_v2_projection_run_attempts
            WHERE thread_id = :thread
              AND (status IN ('pending','starting','running','waiting')
                OR run_id IN (SELECT value FROM json_each(:runs)))
            ORDER BY run_id ASC, attempt_ordinal ASC",
        )?,
        nodes: {
            let mut statement = transaction.prepare_cached(
                "SELECT node.payload_json, retained.key AS position
            FROM json_each(:nodes) AS retained
            CROSS JOIN orchestration_v2_projection_nodes AS node
              ON node.node_id = retained.value
            WHERE node.thread_id = :thread",
            )?;
            bind(&mut statement, &cohort_values)?;
            let mut rows = statement.raw_query();
            let mut nodes: Vec<(i64, String)> = Vec::new();
            while let Some(row) = rows.next()? {
                nodes.push((row.get(1)?, row.get(0)?));
            }
            nodes.sort_by_key(|(position, _)| *position);
            nodes
                .iter()
                .map(|(_, payload)| js::parse_object(payload).ok_or(ReadError::Payload))
                .collect::<Result<_, _>>()?
        },
        subagents: read(
            "SELECT payload_json FROM orchestration_v2_projection_subagents
            WHERE thread_id = :thread
              AND (status IN ('pending','starting','running','waiting')
                OR run_id IN (SELECT value FROM json_each(:runs))
                OR parent_node_id IN (SELECT value FROM json_each(:nodes)))
            ORDER BY COALESCE(started_at, ''), subagent_id ASC",
        )?,
        provider_sessions: read(
            "SELECT DISTINCT sessions.payload_json
            FROM orchestration_v2_projection_provider_sessions AS sessions
            INNER JOIN orchestration_v2_projection_provider_session_bindings AS bindings
              ON bindings.provider_session_id = sessions.provider_session_id
            LEFT JOIN orchestration_v2_projection_provider_threads AS threads
              ON threads.provider_session_id = sessions.provider_session_id
            WHERE bindings.thread_id = :thread
              AND (sessions.status IN ('starting','running','waiting')
                OR threads.provider_thread_id IN (SELECT value FROM json_each(:provider_threads)))
            ORDER BY sessions.updated_at ASC, sessions.provider_session_id ASC",
        )?,
        provider_threads: read(
            "SELECT payload_json FROM orchestration_v2_projection_provider_threads
            WHERE (thread_id = :thread AND status = 'active')
              OR provider_thread_id IN (SELECT value FROM json_each(:provider_threads))
              OR owner_node_id IN (SELECT value FROM json_each(:nodes))
              OR (thread_id = :thread
                AND provider_thread_id = :todo_provider_thread)
            ORDER BY COALESCE(first_run_ordinal, 0), provider_thread_id ASC",
        )?,
        provider_turns: read(
            "SELECT payload_json FROM orchestration_v2_projection_provider_turns
            WHERE thread_id = :thread
              AND (status IN ('starting','running','waiting')
                OR provider_turn_id IN (SELECT value FROM json_each(:provider_turns))
                OR node_id IN (SELECT value FROM json_each(:nodes)))
            ORDER BY provider_thread_id ASC, ordinal ASC",
        )?,
        runtime_requests: read(
            "SELECT payload_json FROM orchestration_v2_projection_runtime_requests
            WHERE thread_id = :thread
              AND (status IN ('pending','waiting')
                OR node_id IN (SELECT value FROM json_each(:nodes))
                OR provider_turn_id IN (SELECT value FROM json_each(:provider_turns)))
            ORDER BY created_at ASC, runtime_request_id ASC",
        )?,
        messages: read(
            "SELECT payload_json FROM (
                  SELECT message.payload_json, message.created_at, message.message_id
                  FROM json_each(:messages) AS wanted
                  CROSS JOIN orchestration_v2_projection_messages AS message
                    ON message.message_id = wanted.value
                  WHERE message.thread_id = :thread
                  UNION
                  SELECT message.payload_json, message.created_at, message.message_id
                  FROM orchestration_v2_projection_runs AS run
                  CROSS JOIN orchestration_v2_projection_messages AS message
                    ON message.run_id = run.run_id
                  WHERE run.thread_id = :thread
                    AND run.status IN ('queued', 'preparing', 'starting', 'running', 'waiting')
                    AND message.thread_id = :thread
                )
                ORDER BY created_at ASC, message_id ASC",
        )?,
        plans: read(&format!(
            "SELECT payload_json FROM orchestration_v2_projection_plans AS plan
                WHERE plan.thread_id = :thread
                  AND (
                    (plan.status = 'active' AND NOT {TODO_LIST_OF_SETTLED_RUN})
                    OR plan.plan_id = :todo_plan
                    OR plan.plan_id IN (
                      SELECT value FROM json_each(:plans)
                    )
                  )
                ORDER BY CASE WHEN plan_id = :todo_plan
                  THEN :todo_last_plan ELSE plan_id END ASC,
                  plan_id = :todo_plan ASC"
        ))?,
        checkpoint_scopes: read(
            "SELECT payload_json FROM orchestration_v2_projection_checkpoint_scopes
            WHERE thread_id = :thread
              AND (run_id IN (SELECT value FROM json_each(:runs))
                OR node_id IN (SELECT value FROM json_each(:nodes))
                OR kind = 'manual')
            ORDER BY ordinal_within_parent ASC, scope_id ASC",
        )?,
        checkpoints: read(
            "SELECT payload_json FROM orchestration_v2_projection_checkpoints
            WHERE thread_id = :thread
              AND (status IN ('pending','capturing')
                OR (run_id IS NULL AND ordinal_within_scope = 0 AND status = 'ready')
                OR checkpoint_id = (
                  SELECT checkpoint_id FROM orchestration_v2_projection_checkpoints
                  WHERE thread_id = :thread AND status = 'ready'
                    AND app_run_ordinal IS NOT NULL
                  ORDER BY app_run_ordinal DESC LIMIT 1
                )
                OR checkpoint_id IN (SELECT value FROM json_each(:checkpoints))
                OR run_id IN (SELECT value FROM json_each(:runs))
                OR node_id IN (SELECT value FROM json_each(:nodes)))
            ORDER BY scope_id ASC, ordinal_within_scope ASC",
        )?,
        context_handoffs: read(
            "SELECT json_remove(payload_json, '$.history', '$.delivery') AS payload_json
                FROM orchestration_v2_projection_context_handoffs AS handoff
                WHERE handoff.thread_id = :thread
                  AND (
                    handoff.status IN ('pending', 'ready')
                    OR handoff.context_handoff_id IN (
                      SELECT value FROM json_each(:handoffs)
                    )
                  )
                ORDER BY rowid ASC",
        )?,
        context_transfers: read(
            "SELECT payload_json FROM orchestration_v2_projection_context_transfers
            WHERE (source_thread_id = :thread OR target_thread_id = :thread)
              AND (status IN ('pending','running','waiting')
                OR target_run_id IN (SELECT value FROM json_each(:runs))
                OR json_extract(payload_json, '$.contextHandoffId') IN
                  (SELECT value FROM json_each(:handoffs)))
            ORDER BY rowid ASC",
        )?,
        turn_items,
        thread,
        visible_turn_items: Vec::new(),
    })
}

/// `sortMessagesByTurnItemOrder` with the loaded items' ordinals.
fn sort_messages(messages: Vec<Record>, turn_items: &[Arc<Record>]) -> Vec<Record> {
    sort_messages_with(messages, turn_items, HashMap::new())
}

/// `sortMessagesByTurnItemOrder` with the first ordinals a read already looked up
/// (`messageOrdinals`), which the items' own lower them.
pub(super) fn sort_messages_with(
    mut messages: Vec<Record>,
    turn_items: &[Arc<Record>],
    first: HashMap<String, i64>,
) -> Vec<Record> {
    let mut ordinals: HashMap<&str, i64> = first
        .iter()
        .map(|(message, ordinal)| (message.as_str(), *ordinal))
        .collect();
    for item in turn_items {
        if !matches!(
            text(item, "type"),
            Some("user_message" | "assistant_message")
        ) {
            continue;
        }
        let (Some(message), Some(ordinal)) = (
            text(item, "messageId"),
            item.get("ordinal").and_then(Value::as_i64),
        ) else {
            continue;
        };
        ordinals
            .entry(message)
            .and_modify(|existing| *existing = (*existing).min(ordinal))
            .or_insert(ordinal);
    }
    let key = |message: &Record| {
        (
            text(message, "id")
                .and_then(|id| ordinals.get(id))
                .copied()
                .unwrap_or(9_007_199_254_740_991),
            message
                .get("createdAt")
                .and_then(js::epoch_millis)
                .unwrap_or_default(),
        )
    };
    // A stable sort, as `toSorted`; ids break ties by code unit, which `localeCompare` matches
    // for the ASCII ids upstream makes.
    messages.sort_by(|left, right| {
        key(left)
            .cmp(&key(right))
            .then_with(|| text(left, "id").cmp(&text(right, "id")))
    });
    messages
}

/// What visibility reads of an item.
fn visibility_item(item: &Record) -> visibility::Item<'_> {
    visibility::Item {
        kind: text(item, "type").unwrap_or_default(),
        run_id: text(item, "runId"),
        node_id: text(item, "nodeId"),
        input_intent: text(item, "inputIntent"),
    }
}

/// `activeLocalTurnItems`: the visible items, numbered from 0.
fn local_visible(projection: &Projection) -> Vec<Projected> {
    let visibility = Visibility::new(
        projection.runs.iter().map(|run| visibility::Run {
            id: text(run, "id").unwrap_or_default(),
            status: text(run, "status").unwrap_or_default(),
            started: run.get("startedAt").is_some_and(|value| !value.is_null()),
        }),
        projection
            .attempts
            .iter()
            .map(|attempt| visibility::Attempt {
                run_id: text(attempt, "runId").unwrap_or_default(),
                root_node_id: text(attempt, "rootNodeId").unwrap_or_default(),
                status: text(attempt, "status").unwrap_or_default(),
            }),
        projection
            .turn_items
            .iter()
            .map(|item| visibility_item(item)),
    );
    projection
        .turn_items
        .iter()
        .filter(|item| visibility.is_visible(visibility_item(item)))
        .enumerate()
        .map(|(position, item)| Projected {
            position,
            visibility: "local",
            source_thread_id: text(item, "threadId").unwrap_or_default().to_owned(),
            source_item_id: text(item, "id").unwrap_or_default().to_owned(),
            item: item.clone(),
        })
        .collect()
}

fn is_deleted(projection: &Projection) -> bool {
    projection
        .thread
        .get("deletedAt")
        .is_some_and(|deleted| !deleted.is_null())
}

/// `MAX(sequence)` of the thread's application events.
pub fn snapshot_sequence(transaction: &Transaction<'_>, thread_id: &str) -> rusqlite::Result<i64> {
    transaction
        .prepare_cached(
            "SELECT MAX(sequence) AS snapshot_sequence
              FROM orchestration_events
              WHERE application_event_version = 2
                AND aggregate_kind = 'thread'
                AND stream_id = ?1",
        )?
        .query_row([thread_id], |row| row.get::<_, Option<i64>>(0))
        .map(Option::unwrap_or_default)
}

/// `getThreadSnapshotWindow` as `subscribeThread` asks for it.
pub fn snapshot_window(
    transaction: &Transaction<'_>,
    thread_id: &str,
) -> Result<Snapshot, ReadError> {
    let mut projection = read_projection(
        transaction,
        thread_id,
        Some(&snapshot_window_spec()),
        &HashSet::new(),
    )?;
    if is_deleted(&projection) {
        return Err(ReadError::NotFound);
    }
    // Pending requests outlive their turn's window; clients read their prompt from the card.
    let retained: HashSet<String> = projection
        .turn_items
        .iter()
        .filter_map(|item| text(item, "id").map(str::to_owned))
        .collect();
    let cards: Vec<Arc<Record>> = records(
        transaction,
        "SELECT item.payload_json
                FROM orchestration_v2_projection_runtime_requests AS request
                CROSS JOIN orchestration_v2_projection_turn_items AS item
                  ON item.node_id = request.node_id
                  AND item.type IN ('approval_request', 'user_input_request')
                  AND json_extract(item.payload_json, '$.requestId') = request.runtime_request_id
                WHERE request.thread_id = :thread AND request.status = 'pending'
                  AND item.thread_id = :thread",
        &[(":thread", Sql::Text(thread_id.to_owned()))],
    )?
    .into_iter()
    .filter(|item| text(item, "id").is_none_or(|id| !retained.contains(id)))
    .map(Arc::new)
    .collect();
    if !cards.is_empty() {
        projection.turn_items.extend(cards);
        let ordinal = |item: &Record| item.get("ordinal").and_then(Value::as_i64).unwrap_or(0);
        projection.turn_items.sort_by(|left, right| {
            ordinal(left)
                .cmp(&ordinal(right))
                .then_with(|| text(left, "id").cmp(&text(right, "id")))
        });
    }
    Ok(Snapshot {
        sequence: snapshot_sequence(transaction, thread_id)?,
        projection,
    })
}

/// `readProjection` without a window: the thread's rows and, for a fork, its source's history,
/// a deleted thread's included, as the timeline index reads them.
pub(super) fn whole(
    transaction: &Transaction<'_>,
    thread_id: &str,
) -> Result<Projection, ReadError> {
    read_projection(transaction, thread_id, None, &HashSet::new())
}

/// `getThreadSnapshot`: the whole projection.
pub fn snapshot(transaction: &Transaction<'_>, thread_id: &str) -> Result<Snapshot, ReadError> {
    let projection = read_projection(transaction, thread_id, None, &HashSet::new())?;
    if is_deleted(&projection) {
        return Err(ReadError::NotFound);
    }
    Ok(Snapshot {
        sequence: snapshot_sequence(transaction, thread_id)?,
        projection,
    })
}

#[cfg(test)]
mod tests {
    use super::{ReadError, Sql, Window, records, snapshot_window_spec, texts, window_values};
    use rusqlite::{Connection, Error};
    use tern_server_store::db::Database;

    #[test]
    fn window_anchors_cover_empty_and_populated_history() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(dir.path()).unwrap();

        db.write::<_, Error>(|tx| {
            let mut window = snapshot_window_spec();
            window.user_turn_limit = 1;
            let anchors = |window: &Window| {
                Ok::<_, Error>(
                    window_values(tx, "thread", window)?
                        .into_iter()
                        .filter(|(name, _)| matches!(*name, ":latest" | ":boundary"))
                        .collect::<Vec<_>>(),
                )
            };
            assert_eq!(
                anchors(&window)?,
                [(":latest", Sql::Null), (":boundary", Sql::Integer(0))]
            );

            tx.execute(
                "INSERT INTO orchestration_v2_projection_turn_items
                   (turn_item_id, thread_id, ordinal, type, status, updated_at, payload_json)
                 SELECT 'item-' || value, 'thread', value, 'user_message', 'completed', '', ?1
                 FROM json_each('[40, 10, 30, 20]')",
                [r#"{"inputIntent":"turn_start","createdBy":"user"}"#],
            )?;
            window.anchor = Some("item-30".into());
            assert_eq!(
                anchors(&window)?,
                [
                    (":latest", Sql::Integer(30)),
                    (":boundary", Sql::Integer(10))
                ]
            );
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn missing_binding_fails_before_reading_and_cached_statement_can_be_reused() {
        let mut db = Connection::open_in_memory().unwrap();
        let tx = db.transaction().unwrap();
        let sql = "SELECT :first UNION ALL SELECT :second UNION ALL SELECT :first";
        let partial = [(":first", Sql::Text("discarded".into()))];
        assert!(matches!(
            records(&tx, sql, &partial),
            Err(ReadError::Sqlite(Error::InvalidParameterName(message)))
                if message == "missing binding for :second"
        ));

        let values = [
            (":second", Sql::Text("a".into())),
            (":unused", Sql::Null),
            (":first", Sql::Text("z".into())),
        ];
        assert_eq!(texts(&tx, sql, &values).unwrap(), ["z", "a", "z"]);
        assert!(matches!(
            texts(&tx, sql, &partial),
            Err(Error::InvalidParameterName(_))
        ));
        assert!(
            texts(&tx, "SELECT :first WHERE 0", &values)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn anonymous_parameter_reports_its_index() {
        let mut db = Connection::open_in_memory().unwrap();
        let tx = db.transaction().unwrap();
        assert!(matches!(
            texts(&tx, "SELECT :first, ?", &[(":first", Sql::Null)]),
            Err(Error::InvalidParameterName(message)) if message == "anonymous parameter at index 2"
        ));
    }
}
