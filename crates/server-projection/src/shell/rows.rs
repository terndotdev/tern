//! The shell's queries, as `ProjectionStore.ts` runs them (`selectShellThreadRows` and the
//! reads `readShellSnapshotRows` makes beside it), and the rows they return.
//!
//! The SQL is upstream's, with its fragments (`isIdleCompactionMessage`, `isSilentShellRun`,
//! `presentedShellRunId`, `isBackgroundWakeShellRun`) written out, so a row means here what it
//! means upstream, index hints included.

use std::collections::HashMap;
use std::sync::LazyLock;

use rusqlite::types::Value as Sql;
use rusqlite::{Row, params_from_iter};

use tern_server_store::Snapshot;

/// `IDLE_COMPACTION_TEXT` (`packages/contracts/src/orchestrationV2.ts`).
const IDLE_COMPACTION_TEXT: &str = "/compact";

/// Mirrors `idleCompactionOf`, including JavaScript trim whitespace.
pub fn is_idle_compaction_message(alias: &str) -> String {
    let payload = format!("{alias}.payload_json");
    format!(
        "(
        {alias}.role = 'user'
        AND lower(trim(json_extract({payload}, '$.text'),
          char(9, 10, 11, 12, 13, 32, 160, 5760, 8192, 8193, 8194, 8195,
            8196, 8197, 8198, 8199, 8200, 8201, 8202, 8232, 8233, 8239, 8287, 12288, 65279)
        )) = '{IDLE_COMPACTION_TEXT}'
        AND coalesce(json_array_length({payload}, '$.attachments'), 0) = 0
        AND (
          json_extract({payload}, '$.idleCompaction') IS NOT NULL
          OR (
            json_extract({payload}, '$.createdBy') = 'agent'
            AND json_extract({payload}, '$.creationSource') = 'server'
          )
        )
      )"
    )
}

/// Mirrors `isSilentRunForShell`.
pub fn is_silent_shell_run(run: &str) -> String {
    let prompt = is_idle_compaction_message("prompt");
    format!(
        "(
        {run}.status <> 'failed'
        AND EXISTS (
          SELECT 1 FROM orchestration_v2_projection_messages prompt
          WHERE prompt.message_id = json_extract({run}.payload_json, '$.userMessageId')
            AND {prompt}
        ) AND NOT EXISTS (
          SELECT 1 FROM orchestration_v2_projection_turn_items compaction
          WHERE compaction.thread_id = {run}.thread_id AND compaction.run_id = {run}.run_id
            AND compaction.type = 'compaction'
            AND compaction.status = 'failed'
        )
      )"
    )
}

/// The newest run not held or outlived before it started, matching `latestUnheldRun`.
pub(crate) fn presented_shell_run_id(thread_id: &str) -> String {
    let earlier = is_silent_shell_run("earlier");
    let candidate = is_silent_shell_run("candidate");
    format!(
        "(
      SELECT candidate.run_id
      FROM orchestration_v2_projection_runs candidate
      WHERE candidate.thread_id = {thread_id}
        AND NOT (
          candidate.status = 'queued'
          AND json_extract(candidate.payload_json, '$.queueHeld') IS 1
        )
        AND NOT (
          candidate.status = 'cancelled'
          AND json_extract(candidate.payload_json, '$.startedAt') IS NULL
          AND candidate.completed_at IS NOT NULL
          AND EXISTS (
            SELECT 1 FROM orchestration_v2_projection_runs earlier
            WHERE earlier.thread_id = candidate.thread_id
              AND earlier.ordinal < candidate.ordinal
              AND earlier.status <> 'queued'
              AND NOT {earlier}
              AND (
                earlier.completed_at IS NULL
                OR julianday(earlier.completed_at) >= julianday(candidate.completed_at)
              )
          )
        )
        AND NOT {candidate}
      ORDER BY candidate.ordinal DESC, candidate.run_id DESC
      LIMIT 1
    )"
    )
}

/// Mirrors `isBackgroundWakeRunForShell`.
fn is_background_wake_shell_run(run: &str) -> String {
    format!(
        "EXISTS (
        SELECT 1 FROM orchestration_v2_projection_messages wake
        WHERE wake.message_id = json_extract({run}.payload_json, '$.userMessageId')
          AND json_extract(wake.payload_json, '$.notification.source.kind')
            IN ('background_task', 'background_command', 'command', 'monitor')
          AND json_extract(wake.payload_json, '$.notification.source.work') IS NULL
          AND json_extract(wake.payload_json, '$.notification.outcome') = 'updated'
          AND json_extract(wake.payload_json, '$.delegatedCompletion') IS NULL
      ) AND NOT EXISTS (
        SELECT 1 FROM orchestration_v2_projection_messages steer
        WHERE steer.run_id = {run}.run_id
          AND json_extract(steer.payload_json, '$.createdBy') = 'user'
      )"
    )
}

/// `selectShellThreadRows` up to its `WHERE`, which `Filter` adds.
static THREAD_ROWS: LazyLock<String> = LazyLock::new(|| {
    let presented_wake = is_background_wake_shell_run("presented");
    let blocked_wake = is_background_wake_shell_run("blocked");
    let silent_r = is_silent_shell_run("r");
    let silent_later = is_silent_shell_run("later");
    let idle_message = is_idle_compaction_message("message");
    let presented = presented_shell_run_id("t.thread_id");
    format!(
        "SELECT
              t.thread_id,
              t.payload_json,
              t.fork_run_ids_json,
              CASE
                WHEN json_extract(t.payload_json, '$.forkedFrom.type') = 'run'
                  AND json_extract(t.payload_json, '$.lineage.sideChat') IS NOT 1
                  THEN json_extract(t.payload_json, '$.forkedFrom.threadId')
                ELSE NULL
              END AS forked_from_run_source_thread_id,
              json_extract(t.payload_json, '$.worktreePath') AS worktree_path,
              presented.run_id AS latest_run_id,
              presented.status AS latest_run_status,
              presented.requested_at AS latest_run_requested_at,
              json_extract(presented.payload_json, '$.startedAt') AS latest_run_started_at,
              presented.completed_at AS latest_run_completed_at,
              EXISTS (
                SELECT 1 FROM orchestration_v2_projection_turn_items stop_request
                WHERE stop_request.thread_id = t.thread_id AND stop_request.run_id = presented.run_id
                  AND stop_request.type = 'run_interrupt_request'
              ) AS latest_run_stop_requested,
              {presented_wake} AS latest_run_background_wake,
              active.run_id AS active_run_id,
              active.status AS active_run_status,
              (
                SELECT r.status
                FROM orchestration_v2_projection_runs r
                  INDEXED BY orchestration_v2_projection_runs_thread_status_idx
                WHERE r.thread_id = t.thread_id
                  AND r.status IN ('preparing', 'starting', 'running', 'waiting')
                  AND NOT {silent_r}
                ORDER BY r.ordinal DESC, r.run_id DESC
                LIMIT 1
              ) AS activity_run_status,
              (
                SELECT COALESCE(
                  json_extract(r.payload_json, '$.workStartedAt'),
                  json_extract(r.payload_json, '$.startedAt'),
                  r.requested_at
                )
                FROM orchestration_v2_projection_runs r
                  INDEXED BY orchestration_v2_projection_runs_thread_status_idx
                WHERE r.thread_id = t.thread_id
                  AND r.status IN ('preparing', 'starting', 'running', 'waiting')
                  AND NOT {silent_r}
                ORDER BY r.ordinal DESC, r.run_id DESC
                LIMIT 1
              ) AS activity_run_started_at,
              (
                SELECT json_extract(session.payload_json, '$.lastError')
                FROM orchestration_v2_projection_provider_session_bindings binding
                CROSS JOIN orchestration_v2_projection_provider_sessions session
                  ON session.provider_session_id = binding.provider_session_id
                WHERE binding.thread_id = t.thread_id
                  AND session.provider_instance_id = t.provider_instance_id
                ORDER BY session.updated_at DESC, session.provider_session_id DESC
                LIMIT 1
              ) AS last_error,
              CASE WHEN presented.status = 'failed' THEN COALESCE(
                (
                  SELECT item.payload_json
                  FROM orchestration_v2_projection_turn_items item
                  WHERE item.thread_id = t.thread_id
                    AND item.run_id = presented.run_id
                    AND item.type = 'error' AND item.status = 'failed'
                    AND item.node_id IS json_extract(presented.payload_json, '$.rootNodeId')
                  ORDER BY item.updated_at DESC, item.ordinal DESC, item.turn_item_id DESC
                  LIMIT 1
                ),
                CASE WHEN json_type(presented.payload_json, '$.failure') = 'object'
                THEN json_object('type', 'error', 'failure', presented.payload_json -> '$.failure')
                END
              ) END AS terminal_failure_payload_json,
              blocked.run_id AS blocking_run_id,
              blocked.requested_at AS blocking_run_requested_at,
              json_extract(blocked.payload_json, '$.startedAt') AS blocking_run_started_at,
              blocked.completed_at AS blocking_run_completed_at,
              EXISTS (
                SELECT 1 FROM orchestration_v2_projection_turn_items stop_request
                WHERE stop_request.thread_id = t.thread_id AND stop_request.run_id = blocked.run_id
                  AND stop_request.type = 'run_interrupt_request'
              ) AS blocking_run_stop_requested,
              {blocked_wake} AS blocking_run_background_wake,
              (
                SELECT item.payload_json
                FROM orchestration_v2_projection_turn_items item
                WHERE item.thread_id = t.thread_id
                  AND item.run_id = blocked.run_id
                  AND item.type = 'error' AND item.status = 'failed'
                  AND item.node_id IS json_extract(blocked.payload_json, '$.rootNodeId')
                ORDER BY item.updated_at DESC, item.ordinal DESC, item.turn_item_id DESC
                LIMIT 1
              ) AS blocking_failure_payload_json,
              (
                SELECT request.payload_json
                FROM orchestration_v2_projection_runtime_requests request
                WHERE request.thread_id = t.thread_id
                  AND request.status = 'pending'
                ORDER BY (request.kind = 'user_input') ASC,
                  request.created_at DESC, request.runtime_request_id DESC
                LIMIT 1
              ) AS pending_request_payload_json,
              (
                SELECT secret.payload_json
                FROM orchestration_v2_projection_runs r
                  INDEXED BY orchestration_v2_projection_runs_thread_status_idx
                CROSS JOIN orchestration_v2_projection_turn_items secret
                  INDEXED BY orchestration_v2_projection_turn_items_thread_run_idx
                WHERE r.thread_id = t.thread_id
                  AND r.status IN ('preparing', 'starting', 'running', 'waiting')
                  AND secret.thread_id = t.thread_id AND secret.run_id = r.run_id
                  AND secret.type = 'secret_request' AND secret.status = 'waiting'
                ORDER BY secret.updated_at DESC, secret.turn_item_id DESC
                LIMIT 1
              ) AS pending_secret_request_payload_json,
              (
                SELECT link.payload_json
                FROM orchestration_v2_projection_turn_items link
                  INDEXED BY orchestration_v2_projection_turn_items_waiting_link_idx
                WHERE link.thread_id = t.thread_id
                  AND link.type = 'link_request' AND link.status = 'waiting'
                  AND NOT EXISTS (
                    SELECT 1 FROM orchestration_v2_projection_runs later
                    WHERE later.thread_id = t.thread_id AND later.status = 'completed'
                      AND later.requested_at > COALESCE(
                        json_extract(link.payload_json, '$.startedAt'), link.updated_at
                      )
                      AND NOT {silent_later}
                  )
                ORDER BY link.updated_at DESC, link.turn_item_id DESC
                LIMIT 1
              ) AS pending_link_request_payload_json,
              (
                SELECT message.updated_at
                FROM orchestration_v2_projection_messages message
                WHERE message.thread_id = t.thread_id
                  AND message.role = 'user'
                  AND NOT {idle_message}
                ORDER BY message.updated_at DESC, message.message_id DESC
                LIMIT 1
              ) AS latest_user_message_at,
              (
                SELECT message.updated_at
                FROM orchestration_v2_projection_messages message
                WHERE message.thread_id = t.thread_id
                  AND message.role = 'user'
                  AND json_extract(message.payload_json, '$.createdBy') = 'user'
                  AND NOT {idle_message}
                ORDER BY message.updated_at DESC, message.message_id DESC
                LIMIT 1
              ) AS latest_user_authored_message_at,
              EXISTS (
                SELECT 1
                FROM orchestration_v2_projection_plans plan
                WHERE plan.thread_id = t.thread_id
                  AND plan.kind = 'proposed_plan'
                  AND plan.status = 'active'
              ) AS has_actionable_proposed_plan
            FROM orchestration_v2_projection_threads t
            LEFT JOIN orchestration_v2_projection_runs active ON active.run_id = (
              SELECT r.run_id
              FROM orchestration_v2_projection_runs r
                INDEXED BY orchestration_v2_projection_runs_thread_status_idx
              WHERE r.thread_id = t.thread_id
                AND r.status IN ('preparing', 'starting', 'running')
                AND NOT {silent_r}
              ORDER BY r.ordinal DESC, r.run_id DESC
              LIMIT 1
            )
            LEFT JOIN orchestration_v2_projection_runs presented
              ON presented.run_id = {presented}
            LEFT JOIN orchestration_v2_projection_runs blocked ON blocked.run_id = (
              SELECT candidate.run_id
              FROM orchestration_v2_projection_runs candidate
              WHERE candidate.thread_id = t.thread_id
                AND candidate.status <> 'queued'
                AND NOT (
                  candidate.status = 'cancelled'
                  AND json_extract(candidate.payload_json, '$.startedAt') IS NULL
                )
              ORDER BY candidate.completed_at IS NULL DESC, candidate.completed_at DESC,
                candidate.ordinal DESC, candidate.run_id DESC
              LIMIT 1
            ) AND blocked.status = 'failed'
            WHERE "
    )
});

/// Which threads `selectShellThreadRows` reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Location {
    Active,
    Archive,
    /// Either, as reads by id ask.
    Any,
}

/// The options of `selectShellThreadRows` the shell reads use.
#[derive(Debug, Clone)]
pub struct Filter<'a> {
    pub thread_id: Option<&'a str>,
    pub location: Location,
    pub thread_ids: Option<&'a [String]>,
    /// A retained fork still shows the history of a deleted source run.
    pub include_deleted: bool,
}

impl Filter<'_> {
    fn sql(&self) -> (String, Vec<Sql>) {
        let mut sql = THREAD_ROWS.clone();
        let mut params = Vec::new();
        sql.push_str(if self.include_deleted {
            "1 = 1"
        } else {
            "t.deleted_at IS NULL"
        });
        if let Some(thread_id) = self.thread_id {
            sql.push_str(" AND t.thread_id = ?");
            params.push(Sql::Text(thread_id.to_owned()));
        }
        sql.push_str(match self.location {
            Location::Active => " AND t.archived_at IS NULL",
            Location::Archive => " AND t.archived_at IS NOT NULL",
            Location::Any => "",
        });
        if let Some(thread_ids) = self.thread_ids {
            sql.push_str(" AND t.thread_id IN (SELECT value FROM json_each(?))");
            params.push(Sql::Text(id_list(thread_ids)));
        }
        sql.push_str("\n            ORDER BY t.updated_at ASC, t.thread_id ASC");
        (sql, params)
    }
}

/// `encodeIdList`: the ids as a JSON array.
fn id_list(ids: &[String]) -> String {
    #[expect(
        clippy::expect_used,
        reason = "A slice of strings has no fallible JSON keys or custom serializers"
    )]
    serde_json::to_string(ids).expect("strings encode")
}

/// A value read as upstream's row would hold it. `node:sqlite` gives SQLite's own types back, so
/// a column that holds another type than the code expects is a row Rust does not answer.
#[derive(Debug, Clone, PartialEq)]
pub enum Cell {
    Null,
    Integer(i64),
    Real(f64),
    Text(String),
}

impl Cell {
    pub(super) fn read_at(row: &Row<'_>, index: usize) -> rusqlite::Result<Self> {
        Ok(match row.get::<_, Sql>(index)? {
            Sql::Null => Self::Null,
            Sql::Integer(n) => Self::Integer(n),
            Sql::Real(n) => Self::Real(n),
            Sql::Text(text) => Self::Text(text),
            // No shell column holds bytes, so a blob fails the read.
            Sql::Blob(_) => {
                return Err(rusqlite::Error::InvalidColumnType(
                    index,
                    String::new(),
                    rusqlite::types::Type::Blob,
                ));
            }
        })
    }

    /// A text column, `None` for SQL `NULL`, and `None` again for another
    /// type, which upstream's row schema refuses.
    pub fn text(&self) -> Option<Option<&str>> {
        match self {
            Self::Null => Some(None),
            Self::Text(text) => Some(Some(text)),
            _ => None,
        }
    }

    /// A flag upstream compares with `=== 1`.
    pub fn is_one(&self) -> bool {
        matches!(self, Self::Integer(1))
    }
}

/// `ShellThreadRow`.
#[derive(Debug, Clone)]
pub struct ThreadRow {
    pub thread_id: String,
    pub payload_json: String,
    pub fork_run_ids_json: Cell,
    pub forked_from_run_source_thread_id: Cell,
    pub worktree_path: Cell,
    pub latest_run_id: Cell,
    pub latest_run_status: Cell,
    pub latest_run_requested_at: Cell,
    pub latest_run_started_at: Cell,
    pub latest_run_completed_at: Cell,
    pub latest_run_stop_requested: Cell,
    pub latest_run_background_wake: Cell,
    pub active_run_id: Cell,
    pub active_run_status: Cell,
    pub activity_run_status: Cell,
    pub activity_run_started_at: Cell,
    pub last_error: Cell,
    pub terminal_failure_payload_json: Cell,
    pub blocking_run_id: Cell,
    pub blocking_run_requested_at: Cell,
    pub blocking_run_started_at: Cell,
    pub blocking_run_completed_at: Cell,
    pub blocking_run_stop_requested: Cell,
    pub blocking_run_background_wake: Cell,
    pub blocking_failure_payload_json: Cell,
    pub pending_request_payload_json: Cell,
    pub pending_secret_request_payload_json: Cell,
    pub pending_link_request_payload_json: Cell,
    pub latest_user_message_at: Cell,
    pub latest_user_authored_message_at: Cell,
    pub has_actionable_proposed_plan: Cell,
}

impl ThreadRow {
    fn read(row: &Row<'_>) -> rusqlite::Result<Self> {
        let cell = |index| Cell::read_at(row, index);
        Ok(Self {
            thread_id: row.get(0)?,
            payload_json: row.get(1)?,
            fork_run_ids_json: cell(2)?,
            forked_from_run_source_thread_id: cell(3)?,
            worktree_path: cell(4)?,
            latest_run_id: cell(5)?,
            latest_run_status: cell(6)?,
            latest_run_requested_at: cell(7)?,
            latest_run_started_at: cell(8)?,
            latest_run_completed_at: cell(9)?,
            latest_run_stop_requested: cell(10)?,
            latest_run_background_wake: cell(11)?,
            active_run_id: cell(12)?,
            active_run_status: cell(13)?,
            activity_run_status: cell(14)?,
            activity_run_started_at: cell(15)?,
            last_error: cell(16)?,
            terminal_failure_payload_json: cell(17)?,
            blocking_run_id: cell(18)?,
            blocking_run_requested_at: cell(19)?,
            blocking_run_started_at: cell(20)?,
            blocking_run_completed_at: cell(21)?,
            blocking_run_stop_requested: cell(22)?,
            blocking_run_background_wake: cell(23)?,
            blocking_failure_payload_json: cell(24)?,
            pending_request_payload_json: cell(25)?,
            pending_secret_request_payload_json: cell(26)?,
            pending_link_request_payload_json: cell(27)?,
            latest_user_message_at: cell(28)?,
            latest_user_authored_message_at: cell(29)?,
            has_actionable_proposed_plan: cell(30)?,
        })
    }

    /// The thread a run fork inherits from, when the row names one.
    pub fn fork_source(&self) -> Option<&str> {
        match &self.forked_from_run_source_thread_id {
            Cell::Text(id) => Some(id),
            _ => None,
        }
    }
}

pub fn thread_rows(
    snapshot: &Snapshot<'_>,
    filter: &Filter<'_>,
) -> rusqlite::Result<Vec<ThreadRow>> {
    let (sql, params) = filter.sql();
    let mut statement = snapshot.prepare_cached(&sql)?;
    let rows = statement.query_map(params_from_iter(params), ThreadRow::read)?;
    rows.collect()
}

/// `ShellRunRow`.
#[derive(Debug, Clone)]
pub struct RunRow {
    pub thread_id: String,
    pub run_id: String,
    pub ordinal: i64,
    pub rolled_back_at: Option<String>,
}

pub fn run_rows(snapshot: &Snapshot<'_>, thread_ids: &[String]) -> rusqlite::Result<Vec<RunRow>> {
    let mut statement = snapshot.prepare_cached(
        "SELECT thread_id, run_id, ordinal,
              CASE WHEN status = 'rolled_back' THEN completed_at END AS rolled_back_at
            FROM orchestration_v2_projection_runs
            WHERE thread_id IN (SELECT value FROM json_each(?1))",
    )?;
    let rows = statement.query_map([id_list(thread_ids)], |row| {
        Ok(RunRow {
            thread_id: row.get(0)?,
            run_id: row.get(1)?,
            ordinal: row.get(2)?,
            rolled_back_at: row.get(3)?,
        })
    })?;
    rows.collect()
}

/// `selectShellRunItemCounts`: each run's items a fork inherits.
pub fn run_item_counts(
    snapshot: &Snapshot<'_>,
    thread_ids: &[String],
) -> rusqlite::Result<Vec<(String, String, i64)>> {
    let mut statement = snapshot.prepare_cached(
        "SELECT per_run.thread_id, per_run.run_key AS run_id,
          per_run.item_count - CASE
            WHEN EXISTS (
              SELECT 1
              FROM orchestration_v2_projection_runs AS run
                INDEXED BY orchestration_v2_projection_runs_run_status_idx
              WHERE run.run_id = per_run.run_key
                AND (
                  run.status IN ('queued', 'cancelled')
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
            ) THEN (
              SELECT COUNT(*)
              FROM orchestration_v2_projection_turn_items AS held
                INDEXED BY orchestration_v2_projection_turn_items_queued_input_idx
              WHERE held.run_id = per_run.run_key
                AND held.type = 'user_message'
                AND json_valid(held.payload_json)
                AND json_extract(held.payload_json, '$.inputIntent') = 'queued_turn'
                AND NOT EXISTS (
                  SELECT 1 FROM orchestration_v2_projection_runs AS started
                  WHERE started.run_id = held.run_id
                    AND started.status <> 'queued'
                    AND json_extract(started.payload_json, '$.startedAt') IS NOT NULL
                )
            )
            ELSE 0
          END AS item_count
        FROM orchestration_v2_projection_turn_item_counts AS per_run
        WHERE per_run.run_key <> '' AND per_run.thread_id IN (SELECT value FROM json_each(?1))",
    )?;
    let rows = statement.query_map([id_list(thread_ids)], |row| {
        Ok((row.get(0)?, row.get(1)?, row.get(2)?))
    })?;
    rows.collect()
}

/// `selectShellItemCounts`: a thread's visible items, and those of no run.
pub fn item_counts(
    snapshot: &Snapshot<'_>,
    thread_ids: &[String],
) -> rusqlite::Result<HashMap<String, (i64, i64)>> {
    let mut statement = snapshot.prepare_cached(
        "SELECT totals.thread_id,
          totals.item_count - COALESCE((
            SELECT SUM(CASE WHEN r.status = 'rolled_back' THEN counts.item_count ELSE (
              SELECT COUNT(*)
              FROM orchestration_v2_projection_turn_items held
              INDEXED BY orchestration_v2_projection_turn_items_queued_input_idx
              WHERE held.run_id = counts.run_key
                AND held.type = 'user_message'
                AND json_valid(held.payload_json)
                AND json_extract(held.payload_json, '$.inputIntent') = 'queued_turn'
                AND NOT EXISTS (
                  SELECT 1 FROM orchestration_v2_projection_runs AS started
                  WHERE started.run_id = held.run_id
                    AND started.status <> 'queued'
                    AND json_extract(started.payload_json, '$.startedAt') IS NOT NULL
                )
            ) END)
            FROM orchestration_v2_projection_runs r
              INDEXED BY orchestration_v2_projection_runs_hidden_items_idx
            JOIN orchestration_v2_projection_turn_item_counts counts
              ON counts.thread_id = r.thread_id AND counts.run_key = r.run_id
            WHERE r.thread_id = totals.thread_id
              AND r.status IN ('rolled_back', 'queued', 'cancelled')
          ), 0) AS item_count,
          COALESCE((
            SELECT runless.item_count
            FROM orchestration_v2_projection_turn_item_counts runless
            WHERE runless.thread_id = totals.thread_id AND runless.run_key = ''
          ), 0) AS runless_item_count
        FROM orchestration_v2_projection_thread_item_counts totals
        WHERE totals.thread_id IN (SELECT value FROM json_each(?1))",
    )?;
    let rows = statement.query_map([id_list(thread_ids)], |row| {
        Ok((row.get(0)?, (row.get(1)?, row.get(2)?)))
    })?;
    rows.collect()
}

/// `selectShellProviderThreadRows`: `(thread_id, payload_json)`.
pub fn provider_thread_rows(
    snapshot: &Snapshot<'_>,
    thread_ids: &[String],
) -> rusqlite::Result<Vec<(String, String)>> {
    let mut statement = snapshot.prepare_cached(
        "SELECT thread_id, payload_json
            FROM orchestration_v2_projection_provider_threads
            WHERE thread_id IN (SELECT value FROM json_each(?1))",
    )?;
    let rows = statement.query_map([id_list(thread_ids)], |row| Ok((row.get(0)?, row.get(1)?)))?;
    rows.collect()
}

/// A row of `selectShellPendingTurnItemRows`.
#[derive(Debug, Clone)]
pub struct PendingItemRow {
    pub thread_id: String,
    pub payload_json: String,
    pub owning_provider_instance_id: Option<String>,
}

/// `selectShellPendingTurnItemRows`: the turn items that may still be working, for the pending
/// background work and thread waits of these threads.
pub fn pending_turn_items(
    snapshot: &Snapshot<'_>,
    thread_ids: &[String],
    active_run_ids: &[String],
) -> rusqlite::Result<Vec<PendingItemRow>> {
    let mut sql = String::from(
        "SELECT i.thread_id, i.payload_json, p.provider_instance_id AS owning_provider_instance_id
      FROM orchestration_v2_projection_turn_items i
        INDEXED BY orchestration_v2_projection_turn_items_shell_pending_idx
      LEFT JOIN orchestration_v2_projection_provider_threads p
        ON p.provider_thread_id = i.provider_thread_id
      LEFT JOIN orchestration_v2_projection_runs r
        ON r.run_id = i.run_id
      WHERE i.type IN ('command_execution', 'dynamic_tool', 'subagent')
        AND i.status NOT IN ('completed', 'interrupted', 'failed', 'cancelled')
        AND (i.run_id IS NULL OR r.status <> 'rolled_back')
        AND i.thread_id IN (SELECT value FROM json_each(?1))
      UNION ALL
      SELECT i.thread_id, json_set(i.payload_json, '$.status', 'waiting') AS payload_json,
        NULL AS owning_provider_instance_id
      FROM orchestration_v2_projection_subagents task
        INDEXED BY orchestration_v2_projection_subagents_settled_idx
      CROSS JOIN orchestration_v2_projection_runs r ON r.run_id = task.run_id
      CROSS JOIN orchestration_v2_projection_turn_items i
        INDEXED BY orchestration_v2_projection_turn_items_node_ordinal_idx
        ON i.node_id = task.subagent_id AND i.thread_id = task.thread_id AND i.type = 'subagent'
      WHERE task.status IN ('completed', 'interrupted', 'failed', 'cancelled')
        AND r.status <> 'rolled_back'
        AND task.completion_delivery_state IN ('claimed', 'pending')
        AND task.origin = 'app_owned'
        AND task.thread_id IN (SELECT value FROM json_each(?1))
        AND i.status IN ('completed', 'interrupted', 'failed', 'cancelled')
        AND json_extract(r.payload_json, '$.delegatedCompletion.disposition') = 'open'
        AND json_extract(r.payload_json, '$.delegatedCompletion.delivery.messageId') IS NOT NULL",
    );
    if !active_run_ids.is_empty() {
        sql.push_str(
            "
        UNION ALL
        SELECT i.thread_id, i.payload_json, NULL AS owning_provider_instance_id
        FROM orchestration_v2_projection_turn_items i
        WHERE i.run_id IN (SELECT value FROM json_each(?2))
          AND i.type IN ('file_change', 'file_search', 'web_search', 'compaction')
          AND i.status IN ('running', 'waiting')",
        );
    }
    let mut statement = snapshot.prepare_cached(&sql)?;
    let ids = id_list(thread_ids);
    let runs = id_list(active_run_ids);
    let read = |row: &Row<'_>| {
        Ok(PendingItemRow {
            thread_id: row.get(0)?,
            payload_json: row.get(1)?,
            owning_provider_instance_id: row.get(2)?,
        })
    };
    if active_run_ids.is_empty() {
        statement.query_map([ids], read)?.collect()
    } else {
        statement.query_map([ids, runs], read)?.collect()
    }
}

/// `MAX(sequence)` over the thread events of version 2, which `readShellSnapshot` reports.
pub fn thread_sequence(snapshot: &Snapshot<'_>) -> rusqlite::Result<i64> {
    snapshot
        .prepare_cached(
            "SELECT MAX(sequence) AS snapshot_sequence
        FROM orchestration_events
        WHERE application_event_version = 2
          AND aggregate_kind = 'thread'",
        )?
        .query_row([], |row| row.get::<_, Option<i64>>(0))
        .map(Option::unwrap_or_default)
}

/// `latestApplicationSequence` (`persistence/OrchestrationEventStore.ts`).
pub fn application_sequence(snapshot: &Snapshot<'_>) -> rusqlite::Result<i64> {
    snapshot
        .prepare_cached(
            "SELECT MAX(sequence) AS sequence
    FROM orchestration_events INDEXED BY idx_orchestration_events_application_high_water
    WHERE aggregate_kind = 'project'
      OR (application_event_version = 2 AND aggregate_kind = 'thread')",
        )?
        .query_row([], |row| row.get::<_, Option<i64>>(0))
        .map(Option::unwrap_or_default)
}
