//! The workflow records: runs, their steps and each completed step's checkpoint, ported from
//! upstream's `workflows/WorkflowStore.ts` for tern's executor.
//!
//! Every operation runs in one transaction, so a run and its steps never disagree, and blocks on
//! the database: call it through [`WorkflowStore::blocking`] from async code. Writes take the
//! database's one writer, so two at once happen one after the other, and each checks what it
//! changes as it finds it: a step is completed only by its latest attempt, and a run that has
//! ended refuses every change.
//!
//! The records have a revision, which goes up with every write that changes one of them and is
//! kept beside them, so it never goes back when the server starts again. What is read together
//! with it is known to be older or newer than what was read before.
//!
//! A person can delete a run that has ended. The key it was started under is kept, so that what
//! started it, such as a schedule or an issue on GitHub, does not start it again.

use std::collections::HashSet;
use std::fmt;
use std::sync::Arc;
use std::sync::atomic::AtomicU32;

use jiff::Timestamp;
use jiff::tz::TimeZone;
use rusqlite::types::{FromSql, FromSqlError, FromSqlResult, ValueRef};
use rusqlite::{OptionalExtension, Row, Transaction, params};
use serde_json::{Value, json};
use tern_protocol::server::DEFAULT_WORKFLOW_AGENT_LIMIT;
use tokio::sync::watch;

use super::definitions::{self, Kept};
use super::pools;
use super::{
    Checkpoint, Clock, NewRun, Outcome, Run, RunStatus, RunSummary, Step, StepKind, StepStatus,
    StepThread, Subject, SystemClock,
};
use crate::schedule::iso;
use tern_server_store::db::Database;
use tern_server_wire::schema::js_trim;

/// The engine tag tern's executor records on its runs.
pub const ENGINE: &str = "tern";

/// The checkpoint format this version writes and reads, kept beside each output so a later
/// format can tell the two apart.
const CHECKPOINT_FORMAT: u64 = 1;

/// How much of a step's result is kept for display, in UTF-16 units as upstream counts them.
pub(super) const STEP_RESULT_KEPT: usize = 8_000;
pub(super) const DETAIL_KEPT: usize = 2_000;
pub(super) const TITLE_KEPT: usize = 200;

/// Where the records' revision is kept in upstream's `workflow_store`, whose other keys are
/// workflows' own.
const REVISION_KEY: &str = "tern/revision";

/// Where the revision is kept beside it at which a person last changed which runs have ended or
/// what one of them is called.
const HISTORY_KEY: &str = "tern/history-revision";

/// What the keys of the runs a person deleted start with there; the workflow and the key a run was
/// started under follow.
const DELETED_KEYS: &str = "tern/deleted-runs/";

pub(super) const SUMMARY_COLUMNS: &str = "run_id, workflow, version, engine_tag, idempotency_key, title, \
     subject_json, status, detail, result_json, pauses, held, started_at, updated_at, ended_at, \
     json_extract(tern_definition_json, '$.hash'), tern_title, tern_pinned_at, \
     (SELECT c.key FROM workflow_run_references c \
      WHERE c.run_id = workflow_runs.run_id AND c.origin = 'coordinator')";

/// Why an operation changed nothing.
#[derive(Debug)]
pub enum StoreError {
    /// The database failed, and the transaction was rolled back.
    Sqlite(rusqlite::Error),
    /// No run has this id.
    NoRun(String),
    NoStep {
        run_id: String,
        step: String,
    },
    /// The run has ended, so nothing of it changes again.
    Ended {
        run_id: String,
        status: RunStatus,
    },
    /// The run has not ended, so it is still needed.
    Unfinished(String),
    /// A person deleted the run of the workflow that was started under the same key.
    Deleted(String),
    /// No person approved that version of the definition, or the approval was taken back.
    NotApproved {
        workflow: String,
        version: u32,
    },
    /// The step completed, and a completed step is not run again.
    StepCompleted {
        run_id: String,
        step: String,
    },
    /// The attempt is no longer the step's running one: a later attempt took over, or it ended.
    StaleAttempt {
        run_id: String,
        step: String,
        attempt: u32,
    },
    /// A row holds something this version of tern did not write.
    Unreadable(String),
    /// The blocking task the operation ran on stopped before it finished.
    Interrupted(String),
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Sqlite(error) => write!(
                f,
                "The workflow records could not be read or saved, so nothing changed: {error}. \
                 Try again, and restart tern if it keeps happening."
            ),
            Self::NoRun(run_id) => write!(f, "There is no workflow run {run_id}."),
            Self::NoStep { run_id, step } => {
                write!(f, "Workflow run {run_id} has no step named {step}.")
            }
            Self::Ended { run_id, status } => write!(
                f,
                "Workflow run {run_id} has already ended as {}, so it cannot change. \
                 Start a new run to do it again.",
                status.as_str()
            ),
            Self::Unfinished(run_id) => write!(
                f,
                "Workflow run {run_id} has not ended. Cancel it before deleting it."
            ),
            Self::Deleted(workflow) => write!(
                f,
                "The run of the workflow {workflow} that this start made was deleted, so it is \
                 not started again. Start the workflow anew for another run."
            ),
            Self::NotApproved { workflow, version } => write!(
                f,
                "No approved version {version} of the workflow {workflow} is on this server. \
                 Approve its definition, or pick a version that is approved."
            ),
            Self::StepCompleted { run_id, step } => write!(
                f,
                "Step {step} of workflow run {run_id} has already completed, \
                 so it is not run again."
            ),
            Self::StaleAttempt {
                run_id,
                step,
                attempt,
            } => write!(
                f,
                "Attempt {attempt} of step {step} in workflow run {run_id} is no longer running, \
                 so its result was not recorded."
            ),
            Self::Unreadable(what) => write!(
                f,
                "A workflow record could not be read: {what}. It may have been written by a \
                 newer version of tern; update tern to read it."
            ),
            Self::Interrupted(why) => write!(
                f,
                "The workflow records were not updated because the server stopped the \
                 operation: {why}. Try again."
            ),
        }
    }
}

impl std::error::Error for StoreError {}

impl From<rusqlite::Error> for StoreError {
    fn from(error: rusqlite::Error) -> Self {
        match error {
            rusqlite::Error::FromSqlConversionFailure(_, _, cause) => {
                Self::Unreadable(cause.to_string())
            }
            error => Self::Sqlite(error),
        }
    }
}

/// Why a column does not hold what this module reads from it.
pub(super) fn unreadable(what: String) -> FromSqlError {
    FromSqlError::Other(what.into())
}

/// A JSON column.
pub(super) struct Json(pub(super) Value);

impl FromSql for Json {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        serde_json::from_str(value.as_str()?)
            .map(Self)
            .map_err(|error| unreadable(format!("stored JSON does not parse: {error}")))
    }
}

/// A count the tables keep as an integer.
pub(super) fn count(row: &Row<'_>, index: usize) -> rusqlite::Result<u32> {
    let value: i64 = row.get(index)?;
    u32::try_from(value).map_err(|_| {
        rusqlite::Error::FromSqlConversionFailure(
            index,
            rusqlite::types::Type::Integer,
            format!("{value} is not a count").into(),
        )
    })
}

/// A column that holds one of a closed set of names, which `parse` knows.
pub(super) fn named<T>(
    row: &Row<'_>,
    index: usize,
    parse: fn(&str) -> Option<T>,
) -> rusqlite::Result<T> {
    let text: String = row.get(index)?;
    parse(&text).ok_or_else(|| {
        let column = row.as_ref().column_name(index).unwrap_or("name");
        rusqlite::Error::FromSqlConversionFailure(
            index,
            rusqlite::types::Type::Text,
            format!("{text:?} is not a {column} tern knows").into(),
        )
    })
}

/// `text` cut to `units` UTF-16 units, as upstream cuts it, never inside a character.
pub(super) fn cut(text: &str, units: usize) -> &str {
    let mut used = 0;
    for (index, character) in text.char_indices() {
        used += character.len_utf16();
        if used > units {
            return &text[..index];
        }
    }
    text
}

fn subject_json(subject: &Subject) -> String {
    json!({
        "kind": subject.kind,
        "key": subject.key,
        "address": subject.address,
        "title": cut(&subject.title, TITLE_KEPT),
        "url": subject.url,
    })
    .to_string()
}

/// A `subject_json` as [`subject_json`] writes it.
impl FromSql for Subject {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        let Json(mut value) = Json::column_result(value)?;
        let text = |key: &str| value[key].as_str().map(str::to_owned);
        let invalid = || unreadable("a run's subject lacks its kind, key or title".to_owned());
        Ok(Self {
            kind: text("kind").ok_or_else(invalid)?,
            key: text("key").ok_or_else(invalid)?,
            title: text("title").ok_or_else(invalid)?,
            url: text("url"),
            address: value["address"].take(),
        })
    }
}

pub(super) fn read_summary(row: &Row<'_>) -> rusqlite::Result<RunSummary> {
    Ok(RunSummary {
        id: row.get(0)?,
        workflow: row.get(1)?,
        version: count(row, 2)?,
        engine: row.get(3)?,
        idempotency_key: row.get(4)?,
        title: row.get(5)?,
        subject: row.get(6)?,
        status: named(row, 7, RunStatus::parse)?,
        detail: row.get(8)?,
        result: row.get::<_, Option<Json>>(9)?.map(|Json(value)| value),
        pauses: count(row, 10)?,
        held: row.get::<_, i64>(11)? != 0,
        started_at: row.get(12)?,
        updated_at: row.get(13)?,
        ended_at: row.get(14)?,
        definition_hash: row.get(15)?,
        renamed: row.get(16)?,
        pinned_at: row.get(17)?,
        coordinator: row.get(18)?,
    })
}

fn read_run(row: &Row<'_>) -> rusqlite::Result<Run> {
    Ok(Run {
        summary: read_summary(row)?,
        // A run started before inputs were kept has none to recover.
        input: row
            .get::<_, Option<Json>>(19)?
            .map_or(Value::Null, |Json(value)| value),
        definition: row
            .get::<_, Option<Json>>(20)?
            .map(|Json(kept)| Kept::read(kept)),
    })
}

fn read_step(row: &Row<'_>) -> rusqlite::Result<Step> {
    let thread_id: Option<String> = row.get(5)?;
    Ok(Step {
        name: row.get(0)?,
        kind: named(row, 1, StepKind::parse)?,
        status: named(row, 2, StepStatus::parse)?,
        attempts: count(row, 3)?,
        detail: row.get(4)?,
        // Where it stands in line is read from the pools.
        queue: None,
        thread: match thread_id {
            Some(thread_id) => Some(StepThread {
                thread_id,
                environment_id: row.get(6)?,
                turn_id: row.get(7)?,
            }),
            None => None,
        },
        result: row.get::<_, Option<Json>>(8)?.map(|Json(value)| value),
        said: row.get(9)?,
        started_at: row.get(10)?,
        ended_at: row.get(11)?,
    })
}

/// The run's status while it has not ended.
pub(super) fn live(transaction: &Transaction<'_>, run_id: &str) -> Result<RunStatus, StoreError> {
    let status: Option<RunStatus> = transaction
        .prepare_cached("SELECT status FROM workflow_runs WHERE run_id = ?1")?
        .query_row([run_id], |row| named(row, 0, RunStatus::parse))
        .optional()?;
    match status {
        None => Err(StoreError::NoRun(run_id.to_owned())),
        Some(status) if status.has_ended() => Err(StoreError::Ended {
            run_id: run_id.to_owned(),
            status,
        }),
        Some(status) => Ok(status),
    }
}

/// Checks that `attempt` is the step's running one, in a run that has not ended.
pub(super) fn running_attempt(
    transaction: &Transaction<'_>,
    run_id: &str,
    step: &str,
    attempt: u32,
) -> Result<(), StoreError> {
    live(transaction, run_id)?;
    let found: Option<(StepStatus, u32)> = transaction
        .prepare_cached(
            "SELECT status, attempts FROM workflow_steps WHERE run_id = ?1 AND name = ?2",
        )?
        .query_row([run_id, step], |row| {
            Ok((named(row, 0, StepStatus::parse)?, count(row, 1)?))
        })
        .optional()?;
    match found {
        None => Err(StoreError::NoStep {
            run_id: run_id.to_owned(),
            step: step.to_owned(),
        }),
        Some((StepStatus::Running, current)) if current == attempt => Ok(()),
        Some(_) => Err(StoreError::StaleAttempt {
            run_id: run_id.to_owned(),
            step: step.to_owned(),
            attempt,
        }),
    }
}

fn waits(
    transaction: &Transaction<'_>,
    run_id: &str,
    step: &str,
) -> Result<HashSet<String>, StoreError> {
    let waits: Option<String> = transaction
        .prepare_cached(
            "SELECT tern_waits_json FROM workflow_steps WHERE run_id = ?1 AND name = ?2",
        )?
        .query_row([run_id, step], |row| row.get(0))
        .optional()?
        .flatten();
    // What a newer tern may have written otherwise is as good as nothing seen.
    Ok(waits
        .and_then(|waits| serde_json::from_str(&waits).ok())
        .unwrap_or_default())
}

/// `text` as a page keeps it: whole when it fits, otherwise its start and an ellipsis.
pub(super) fn kept(text: &str) -> String {
    let start = cut(text, STEP_RESULT_KEPT);
    if start.len() == text.len() {
        text.to_owned()
    } else {
        format!("{start}…")
    }
}

/// What a step produced, as a page shows it: a value too long to show is kept as the start of
/// its JSON text.
fn display_result(output: &Value) -> String {
    let full = output.to_string();
    let shown = kept(&full);
    if shown.len() == full.len() {
        full
    } else {
        Value::String(shown).to_string()
    }
}

/// Says what the run is doing, from its steps under way, unless it is paused: a question waits
/// for a person whatever else goes on beside it, then the server's own work counts as running, a
/// run with neither waits for its agent, and one whose every step is in line waits for a place.
/// Said once, so a run keeps when it last changed.
pub(super) fn say_doing(
    transaction: &Transaction<'_>,
    run_id: &str,
    at: &str,
) -> Result<(), StoreError> {
    let doing: Option<(StepKind, String, Option<String>)> = transaction
        .prepare_cached(
            "SELECT kind, name, \
                 (SELECT pool FROM workflow_pool_places p \
                  WHERE p.run_id = s.run_id AND p.name = s.name || '/' || p.pool \
                    AND p.state = 'queued' ORDER BY p.seq LIMIT 1) AS queue \
             FROM workflow_steps s WHERE run_id = ?1 AND status IN ('queued', 'running') \
             ORDER BY queue IS NOT NULL, \
                 CASE kind WHEN 'ask' THEN 0 WHEN 'step' THEN 1 WHEN 'agent' THEN 2 ELSE 3 END, \
                 started_at, rowid \
             LIMIT 1",
        )?
        .query_row([run_id], |row| {
            Ok((named(row, 0, StepKind::parse)?, row.get(1)?, row.get(2)?))
        })
        .optional()?;
    let (status, detail) = match doing {
        Some((_, _, Some(pool))) => (RunStatus::Waiting, Some(format!("queue {pool}"))),
        Some((StepKind::Ask, step, None)) => (RunStatus::Waiting, Some(format!("question {step}"))),
        Some((StepKind::Agent, step, None)) => (RunStatus::Waiting, Some(format!("agent {step}"))),
        Some((StepKind::Wait, step, None)) => (RunStatus::Waiting, Some(format!("signal {step}"))),
        _ => (RunStatus::Running, None),
    };
    transaction
        .prepare_cached(
            "UPDATE workflow_runs SET status = ?2, detail = ?3, updated_at = ?4 \
             WHERE run_id = ?1 AND status != 'paused' AND NOT (status = ?2 AND detail IS ?3)",
        )?
        .execute(params![
            run_id,
            status.as_str(),
            detail.as_deref().map(|detail| cut(detail, DETAIL_KEPT)),
            at
        ])?;
    Ok(())
}

/// Pauses the run in `transaction`; see [`WorkflowStore::run_paused`].
pub(super) fn pause(
    transaction: &Transaction<'_>,
    run_id: &str,
    detail: &str,
    held: bool,
    at: &str,
) -> Result<bool, StoreError> {
    if live(transaction, run_id)? == RunStatus::Paused {
        if held {
            transaction
                .prepare_cached(
                    "UPDATE workflow_runs SET detail = ?2, held = 1, updated_at = ?3 \
                     WHERE run_id = ?1 AND held = 0",
                )?
                .execute(params![run_id, cut(detail, DETAIL_KEPT), at])?;
        }
        return Ok(false);
    }
    transaction
        .prepare_cached(
            "UPDATE workflow_runs SET status = 'paused', detail = ?2, held = ?3, \
             pauses = pauses + 1, updated_at = ?4 WHERE run_id = ?1",
        )?
        .execute(params![run_id, cut(detail, DETAIL_KEPT), held, at])?;
    Ok(true)
}

/// Goes on with a paused run, and with `since`, only from the pause that began then and rests.
pub(super) fn resume(
    transaction: &Transaction<'_>,
    run_id: &str,
    since: Option<&str>,
    at: &str,
) -> Result<bool, StoreError> {
    live(transaction, run_id)?;
    let resumed = transaction
        .prepare_cached(
            "UPDATE workflow_runs SET status = 'running', detail = NULL, held = 0, \
             updated_at = ?3 WHERE run_id = ?1 AND status = 'paused' \
               AND (?2 IS NULL OR (held = 0 AND updated_at = ?2))",
        )?
        .execute(params![run_id, since, at])?
        == 1;
    if resumed {
        say_doing(transaction, run_id, at)?;
    }
    Ok(resumed)
}

/// Checks that the step can have another attempt: it has not completed, nor has its run ended.
fn startable(transaction: &Transaction<'_>, run_id: &str, step: &str) -> Result<(), StoreError> {
    live(transaction, run_id)?;
    let status: Option<StepStatus> = transaction
        .prepare_cached("SELECT status FROM workflow_steps WHERE run_id = ?1 AND name = ?2")?
        .query_row([run_id, step], |row| named(row, 0, StepStatus::parse))
        .optional()?;
    if status == Some(StepStatus::Completed) {
        return Err(StoreError::StepCompleted {
            run_id: run_id.to_owned(),
            step: step.to_owned(),
        });
    }
    Ok(())
}

/// Records that the step waits for a place before its next attempt, since `at` unless it waits
/// already.
pub(super) fn queue_step(
    transaction: &Transaction<'_>,
    run_id: &str,
    step: &str,
    kind: StepKind,
    at: &str,
) -> Result<(), StoreError> {
    startable(transaction, run_id, step)?;
    transaction
        .prepare_cached(
            "INSERT INTO workflow_steps (run_id, name, kind, status, attempts, started_at) \
             VALUES (?1, ?2, ?3, 'queued', 0, ?4) \
             ON CONFLICT (run_id, name) DO UPDATE \
             SET status = 'queued', detail = NULL, ended_at = NULL, \
                 started_at = excluded.started_at \
             WHERE status != 'queued'",
        )?
        .execute(params![run_id, step, kind.as_str(), at])?;
    Ok(())
}

/// Starts the step's next attempt in `transaction` and returns its number; see
/// [`WorkflowStore::step_started`].
pub(super) fn start_step(
    transaction: &Transaction<'_>,
    run_id: &str,
    step: &str,
    kind: StepKind,
    at: &str,
) -> Result<u32, StoreError> {
    startable(transaction, run_id, step)?;
    // The thread stays, so a retry goes on in the thread the step already had.
    let attempt = transaction
        .prepare_cached(
            "INSERT INTO workflow_steps (run_id, name, kind, status, attempts, started_at) \
             VALUES (?1, ?2, ?3, 'running', 1, ?4) \
             ON CONFLICT (run_id, name) DO UPDATE \
             SET status = 'running', attempts = attempts + 1, \
                 detail = NULL, ended_at = NULL, started_at = excluded.started_at \
             RETURNING attempts",
        )?
        .query_row(params![run_id, step, kind.as_str(), at], |row| {
            count(row, 0)
        })?;
    say_doing(transaction, run_id, at)?;
    Ok(attempt)
}

/// Completes the step's running attempt in `transaction`, which has checked it is the running
/// one; see [`WorkflowStore::step_completed`].
pub(super) fn complete_step(
    transaction: &Transaction<'_>,
    run_id: &str,
    step: &str,
    output: &Value,
    said: Option<&str>,
    at: &str,
) -> Result<(), StoreError> {
    let checkpoint = json!({ "format": CHECKPOINT_FORMAT, "output": output }).to_string();
    let said = said
        .map(str::trim)
        .filter(|said| !said.is_empty())
        .map(kept);
    transaction
        .prepare_cached(
            "UPDATE workflow_steps SET status = 'completed', detail = NULL, \
             ended_at = ?3, result_json = ?4, said = ?5, tern_checkpoint_json = ?6 \
             WHERE run_id = ?1 AND name = ?2",
        )?
        .execute(params![
            run_id,
            step,
            at,
            display_result(output),
            said,
            checkpoint
        ])?;
    // A step that finished is progress, so the next pause is the first in a row again; not
    // while paused, when a step beside the one that failed is no progress past it.
    transaction
        .prepare_cached(
            "UPDATE workflow_runs SET pauses = 0, updated_at = ?2 \
             WHERE run_id = ?1 AND status != 'paused'",
        )?
        .execute(params![run_id, at])?;
    say_doing(transaction, run_id, at)
}

/// Ends the run in `transaction` and returns the threads of the steps it stopped; see
/// [`WorkflowStore::run_ended`].
pub(super) fn end_run(
    transaction: &Transaction<'_>,
    run_id: &str,
    outcome: Outcome,
    detail: Option<&str>,
    result: &Value,
    at: &str,
) -> Result<Vec<StepThread>, StoreError> {
    live(transaction, run_id)?;
    transaction
        .prepare_cached(
            "UPDATE workflow_runs SET status = ?2, detail = ?3, result_json = ?4, \
             pauses = 0, held = 0, updated_at = ?5, ended_at = ?5 WHERE run_id = ?1",
        )?
        .execute(params![
            run_id,
            outcome.as_str(),
            detail.map(|detail| cut(detail, DETAIL_KEPT)),
            result.to_string(),
            at
        ])?;
    let stopped = transaction
        .prepare_cached(
            "UPDATE workflow_steps SET status = 'failed', detail = ?2, ended_at = ?3 \
             WHERE run_id = ?1 AND status IN ('queued', 'running') \
             RETURNING thread_id, environment_id, turn_id",
        )?
        .query_map(params![run_id, outcome.as_str(), at], |row| {
            Ok((row.get::<_, Option<String>>(0)?, row.get(1)?, row.get(2)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for table in ["workflow_waits", "workflow_pool_places"] {
        transaction.execute(&format!("DELETE FROM {table} WHERE run_id = ?1"), [run_id])?;
    }
    Ok(stopped
        .into_iter()
        .filter_map(|(thread_id, environment_id, turn_id)| {
            Some(StepThread {
                thread_id: thread_id?,
                environment_id,
                turn_id,
            })
        })
        .collect())
}

/// The records' revision in `transaction`: 0 before anything was recorded.
pub(super) fn revision(transaction: &Transaction<'_>) -> rusqlite::Result<u64> {
    kept_revision(transaction, REVISION_KEY)
}

/// The revision at which a run that had ended was last pinned, unpinned, renamed or deleted: 0 when
/// none ever was. A client reads its older pages of them again after it.
pub(super) fn history_revision(transaction: &Transaction<'_>) -> rusqlite::Result<u64> {
    kept_revision(transaction, HISTORY_KEY)
}

fn kept_revision(transaction: &Transaction<'_>, key: &str) -> rusqlite::Result<u64> {
    let revision: Option<i64> = transaction
        .prepare_cached("SELECT CAST(value_json AS INTEGER) FROM workflow_store WHERE key = ?1")?
        .query_row([key], |row| row.get(0))
        .optional()?;
    Ok(revision.map_or(0, i64::unsigned_abs))
}

/// Keeps that this write, which [`WorkflowStore::write`] gives the next revision, changes a run
/// that has ended.
fn history_changes(transaction: &Transaction<'_>, at: &str) -> rusqlite::Result<()> {
    let next = revision(transaction)? + 1;
    transaction
        .prepare_cached(
            "INSERT INTO workflow_store (key, value_json, updated_at) VALUES (?1, ?2, ?3) \
             ON CONFLICT (key) DO UPDATE \
             SET value_json = excluded.value_json, updated_at = excluded.updated_at",
        )?
        .execute(params![HISTORY_KEY, next.to_string(), at])?;
    Ok(())
}

/// Where it is kept that a person deleted the run started under the workflow and key.
fn deleted_key(workflow: &str, key: &str) -> String {
    format!("{DELETED_KEYS}{workflow}/{key}")
}

/// Whether a person deleted the run that was started under the workflow and key.
pub(super) fn was_deleted(
    transaction: &Transaction<'_>,
    workflow: &str,
    key: &str,
) -> rusqlite::Result<bool> {
    transaction
        .prepare_cached("SELECT EXISTS(SELECT 1 FROM workflow_store WHERE key = ?1)")?
        .query_row([deleted_key(workflow, key)], |row| row.get(0))
}

/// Sets what a person sees of the run in `column` and leaves the time of its last change, which
/// says how long a paused run has rested.
fn set_shown(
    transaction: &Transaction<'_>,
    run_id: &str,
    column: &str,
    value: Option<&str>,
    at: &str,
) -> Result<(), StoreError> {
    let ended: Option<bool> = transaction
        .prepare_cached(&format!(
            "UPDATE workflow_runs SET {column} = ?2 WHERE run_id = ?1 AND {column} IS NOT ?2 \
             RETURNING ended_at IS NOT NULL"
        ))?
        .query_row(params![run_id, value], |row| row.get(0))
        .optional()?;
    if ended == Some(true) {
        history_changes(transaction, at)?;
    }
    Ok(())
}

fn summary(transaction: &Transaction<'_>, run_id: &str) -> Result<RunSummary, StoreError> {
    transaction
        .prepare_cached(&format!(
            "SELECT {SUMMARY_COLUMNS} FROM workflow_runs WHERE run_id = ?1"
        ))?
        .query_row([run_id], read_summary)
        .optional()?
        .ok_or_else(|| StoreError::NoRun(run_id.to_owned()))
}

/// The run's steps in the order they were last started; see [`WorkflowStore::steps`].
pub(super) fn steps(transaction: &Transaction<'_>, run_id: &str) -> Result<Vec<Step>, StoreError> {
    let mut steps: Vec<Step> = transaction
        .prepare_cached(
            "SELECT name, kind, status, attempts, detail, thread_id, environment_id, \
             turn_id, result_json, said, started_at, ended_at \
             FROM workflow_steps WHERE run_id = ?1 ORDER BY started_at, rowid",
        )?
        .query_map([run_id], read_step)?
        .collect::<rusqlite::Result<_>>()?;
    let mut queues = pools::positions(transaction, run_id)?;
    for step in &mut steps {
        step.queue = queues.remove(&step.name);
    }
    Ok(steps)
}

/// The checkpoints of the run's completed steps; see [`WorkflowStore::checkpoints`].
pub(super) fn checkpoints(
    transaction: &Transaction<'_>,
    run_id: &str,
) -> Result<Vec<(String, Checkpoint)>, StoreError> {
    let rows: Vec<(String, Json)> = transaction
        .prepare_cached(
            "SELECT name, tern_checkpoint_json FROM workflow_steps \
             WHERE run_id = ?1 AND status = 'completed' \
               AND tern_checkpoint_json IS NOT NULL \
             ORDER BY started_at, rowid",
        )?
        .query_map([run_id], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    rows.into_iter()
        .map(|(step, Json(mut kept))| {
            if kept["format"].as_u64() != Some(CHECKPOINT_FORMAT) {
                return Err(StoreError::Unreadable(format!(
                    "step {step} of workflow run {run_id} has a checkpoint in format {}",
                    kept["format"]
                )));
            }
            let output = kept["output"].take();
            Ok((step, Checkpoint { output }))
        })
        .collect()
}

/// The run with what it was started with; see [`WorkflowStore::run`].
pub(super) fn run(transaction: &Transaction<'_>, run_id: &str) -> Result<Option<Run>, StoreError> {
    Ok(transaction
        .prepare_cached(&format!(
            "SELECT {SUMMARY_COLUMNS}, input_json, tern_definition_json FROM workflow_runs WHERE run_id = ?1"
        ))?
        .query_row([run_id], read_run)
        .optional()?)
}

/// The run started under the workflow and key.
pub(super) fn run_by_key(
    transaction: &Transaction<'_>,
    workflow: &str,
    key: &str,
) -> Result<Option<Run>, StoreError> {
    Ok(transaction
        .prepare_cached(&format!(
            "SELECT {SUMMARY_COLUMNS}, input_json, tern_definition_json FROM workflow_runs \
             WHERE workflow = ?1 AND idempotency_key = ?2"
        ))?
        .query_row([workflow, key], read_run)
        .optional()?)
}

/// Starts a run in `transaction`; see [`WorkflowStore::start`]. One of a definition keeps what was
/// approved as it stands in the same transaction.
pub(super) fn start_run(
    transaction: &Transaction<'_>,
    run: &NewRun,
    at: &str,
) -> Result<(Run, bool), StoreError> {
    if was_deleted(transaction, &run.workflow, &run.idempotency_key)? {
        // An older tern, which knows nothing of the key, may have started it again.
        let again = run_by_key(transaction, &run.workflow, &run.idempotency_key)?;
        let again = again.ok_or_else(|| StoreError::Deleted(run.workflow.clone()))?;
        return Ok((again, false));
    }
    let title = if run.title.trim().is_empty() {
        format!("{} {}", run.workflow, run.idempotency_key)
    } else {
        run.title.clone()
    };
    let subject = run.subject.as_ref();
    let definition = definitions::kept(transaction, &run.workflow, run.version)?;
    let started = transaction
        .prepare_cached(
            "INSERT INTO workflow_runs (run_id, workflow, version, engine_tag, \
             idempotency_key, title, status, input_json, subject_kind, subject_key, \
             subject_url, subject_json, started_at, updated_at, tern_definition_json) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'running', ?7, ?8, ?9, ?10, ?11, ?12, ?12, ?13) \
             ON CONFLICT (workflow, idempotency_key) DO NOTHING",
        )?
        .execute(params![
            uuid::Uuid::new_v4().to_string(),
            run.workflow,
            run.version,
            ENGINE,
            run.idempotency_key,
            cut(&title, TITLE_KEPT),
            run.input.to_string(),
            subject.map(|subject| &subject.kind),
            subject.map(|subject| &subject.key),
            subject.and_then(|subject| subject.url.as_ref()),
            subject.map(subject_json),
            at,
            definition.map(|definition| definition.encode()),
        ])?
        == 1;
    let kept = run_by_key(transaction, &run.workflow, &run.idempotency_key)?
        .ok_or(rusqlite::Error::QueryReturnedNoRows)?;
    Ok((kept, started))
}

/// The workflow records of one database.
pub struct WorkflowStore {
    db: Arc<Database>,
    clock: Arc<dyn Clock>,
    /// The revision this process last wrote.
    changes: watch::Sender<u64>,
    /// How many agent steps work at once ([`super::pools`]).
    pub(super) agent_limit: AtomicU32,
}

impl WorkflowStore {
    pub fn new(db: Arc<Database>) -> Arc<Self> {
        Self::with_clock(db, Arc::new(SystemClock))
    }

    /// The records, stamped with the times `clock` gives.
    pub fn with_clock(db: Arc<Database>, clock: Arc<dyn Clock>) -> Arc<Self> {
        Arc::new(Self {
            db,
            clock,
            changes: watch::Sender::new(0),
            agent_limit: AtomicU32::new(DEFAULT_WORKFLOW_AGENT_LIMIT),
        })
    }

    /// Wakes when a write of this process changed a record. The value is the revision it wrote.
    pub fn changes(&self) -> watch::Receiver<u64> {
        self.changes.subscribe()
    }

    /// The time the clock gives now.
    pub fn now(&self) -> Timestamp {
        self.clock.now()
    }

    /// The zone the server is in now.
    pub(super) fn time_zone(&self) -> TimeZone {
        self.clock.time_zone()
    }

    pub(super) fn stamp(&self) -> String {
        iso(self.clock.now())
    }

    /// Runs `read` in one read transaction beside the writes ([`Database::snapshot`]).
    pub(super) fn snapshot<T, E: From<rusqlite::Error>>(
        &self,
        read: impl FnOnce(&Transaction<'_>) -> Result<T, E>,
    ) -> Result<T, E> {
        self.db.snapshot(read)
    }

    /// Runs `write` in one transaction ([`Database::write`]), in which the revision goes up when
    /// it changed a record. Every write of what clients read goes through here.
    pub(super) fn write<T, E: From<rusqlite::Error>>(
        &self,
        write: impl FnOnce(&Transaction<'_>) -> Result<T, E>,
    ) -> Result<T, E> {
        let at = self.stamp();
        let (value, written) = self.db.write(|transaction| {
            let before = transaction.total_changes();
            let value = write(transaction)?;
            if transaction.total_changes() == before {
                return Ok::<_, E>((value, None));
            }
            transaction
                .prepare_cached(
                    "INSERT INTO workflow_store (key, value_json, updated_at) \
                     VALUES (?1, '1', ?2) ON CONFLICT (key) DO UPDATE \
                     SET value_json = CAST(value_json AS INTEGER) + 1, \
                         updated_at = excluded.updated_at",
                )?
                .execute([REVISION_KEY, &at])?;
            Ok((value, Some(revision(transaction)?)))
        })?;
        if let Some(written) = written {
            // Two writes can get here in the other order than they committed in.
            self.changes.send_modify(|last| *last = written.max(*last));
        }
        Ok(value)
    }

    /// Runs `write` in one transaction, in which it changes only what no client reads, so the
    /// revision stays and nobody reads anything again.
    pub(super) fn note<T, E: From<rusqlite::Error>>(
        &self,
        write: impl FnOnce(&Transaction<'_>) -> Result<T, E>,
    ) -> Result<T, E> {
        self.db.write(write)
    }

    /// Runs `work` on a blocking thread, off the async runtime's workers, since every operation
    /// here waits on the database.
    pub async fn blocking<T: Send + 'static>(
        self: &Arc<Self>,
        work: impl FnOnce(&Self) -> Result<T, StoreError> + Send + 'static,
    ) -> Result<T, StoreError> {
        let store = self.clone();
        tokio::task::spawn_blocking(move || work(&store))
            .await
            .map_err(|error| StoreError::Interrupted(error.to_string()))?
    }

    /// [`blocking`](Self::blocking), for an operation with failures of its own besides the
    /// store's.
    pub async fn blocking_with<T: Send + 'static, E: From<StoreError> + Send + 'static>(
        self: &Arc<Self>,
        work: impl FnOnce(&Self) -> Result<T, E> + Send + 'static,
    ) -> Result<T, E> {
        let store = self.clone();
        tokio::task::spawn_blocking(move || work(&store))
            .await
            .map_err(|error| StoreError::Interrupted(error.to_string()))?
    }

    /// Starts a run, or returns the one already started under the workflow and key, whatever it
    /// was started with and however it ended. `true` when this call started it. A key whose run a
    /// person deleted starts none.
    pub fn start(&self, run: &NewRun) -> Result<(Run, bool), StoreError> {
        let at = self.stamp();
        self.write(|transaction| start_run(transaction, run, &at))
    }

    pub fn run(&self, run_id: &str) -> Result<Option<Run>, StoreError> {
        self.snapshot(|transaction| run(transaction, run_id))
    }

    /// Runs newest first, of one status or of every one, up to `limit`.
    pub fn runs(
        &self,
        status: Option<RunStatus>,
        limit: usize,
    ) -> Result<Vec<RunSummary>, StoreError> {
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        self.snapshot(|transaction| {
            Ok(transaction
                .prepare_cached(&format!(
                    "SELECT {SUMMARY_COLUMNS} FROM workflow_runs \
                     WHERE ?1 IS NULL OR status = ?1 \
                     ORDER BY started_at DESC, rowid DESC LIMIT ?2"
                ))?
                .query_map(params![status.map(RunStatus::as_str), limit], read_summary)?
                .collect::<rusqlite::Result<_>>()?)
        })
    }

    /// Every run that has not ended, oldest first, with what it was started with: what a
    /// server that starts again resumes.
    pub fn unfinished(&self) -> Result<Vec<Run>, StoreError> {
        self.snapshot(|transaction| {
            Ok(transaction
                .prepare_cached(&format!(
                    "SELECT {SUMMARY_COLUMNS}, input_json, tern_definition_json FROM workflow_runs \
                     WHERE ended_at IS NULL ORDER BY started_at, rowid"
                ))?
                .query_map([], read_run)?
                .collect::<rusqlite::Result<_>>()?)
        })
    }

    /// The run's steps in the order they were last started.
    pub fn steps(&self, run_id: &str) -> Result<Vec<Step>, StoreError> {
        self.snapshot(|transaction| steps(transaction, run_id))
    }

    /// The checkpoints of the run's completed steps, by step, in the order they were started.
    pub fn checkpoints(&self, run_id: &str) -> Result<Vec<(String, Checkpoint)>, StoreError> {
        self.snapshot(|transaction| checkpoints(transaction, run_id))
    }

    /// Starts the step's next attempt and returns its number. A step that failed, or that was
    /// running when the server stopped, starts again; one that completed does not.
    pub fn step_started(
        &self,
        run_id: &str,
        step: &str,
        kind: StepKind,
    ) -> Result<u32, StoreError> {
        let at = self.stamp();
        self.write(|transaction| start_step(transaction, run_id, step, kind, &at))
    }

    /// Records the thread and turn an agent step's attempt works in.
    pub fn step_thread(
        &self,
        run_id: &str,
        step: &str,
        attempt: u32,
        thread: &StepThread,
    ) -> Result<(), StoreError> {
        self.set_step_thread(run_id, step, attempt, Some(thread))
    }

    /// Takes back the thread and turn recorded for an attempt that never got its turn: the step
    /// is linked again to the `earlier` ones, those of the attempt before it, or to none.
    pub fn step_thread_taken_back(
        &self,
        run_id: &str,
        step: &str,
        attempt: u32,
        earlier: Option<&StepThread>,
    ) -> Result<(), StoreError> {
        self.set_step_thread(run_id, step, attempt, earlier)
    }

    /// Records that the agent of the attempt waited for its background work once its turn `turn`,
    /// a run of its thread, had ended.
    pub fn step_waited(
        &self,
        run_id: &str,
        step: &str,
        attempt: u32,
        turn: &str,
    ) -> Result<(), StoreError> {
        self.write(|transaction| {
            running_attempt(transaction, run_id, step, attempt)?;
            let mut waits = waits(transaction, run_id, step)?;
            waits.insert(turn.to_owned());
            transaction
                .prepare_cached(
                    "UPDATE workflow_steps SET tern_waits_json = ?3 WHERE run_id = ?1 AND name = ?2",
                )?
                .execute(params![run_id, step, json!(waits).to_string()])?;
            Ok(())
        })
    }

    /// The turns after which the step's agent waited for its background work, whichever attempt
    /// they were of.
    pub fn step_waits(&self, run_id: &str, step: &str) -> Result<HashSet<String>, StoreError> {
        self.db.read(|transaction| waits(transaction, run_id, step))
    }

    fn set_step_thread(
        &self,
        run_id: &str,
        step: &str,
        attempt: u32,
        thread: Option<&StepThread>,
    ) -> Result<(), StoreError> {
        self.write(|transaction| {
            running_attempt(transaction, run_id, step, attempt)?;
            transaction
                .prepare_cached(
                    "UPDATE workflow_steps SET thread_id = ?3, environment_id = ?4, turn_id = ?5 \
                     WHERE run_id = ?1 AND name = ?2",
                )?
                .execute(params![
                    run_id,
                    step,
                    thread.map(|thread| &thread.thread_id),
                    thread.and_then(|thread| thread.environment_id.as_ref()),
                    thread.and_then(|thread| thread.turn_id.as_ref())
                ])?;
            Ok(())
        })
    }

    /// Whether `attempt` is still the step's running one, in a run that has not ended; the error
    /// says why it is not.
    pub fn step_running(&self, run_id: &str, step: &str, attempt: u32) -> Result<(), StoreError> {
        self.db
            .read(|transaction| running_attempt(transaction, run_id, step, attempt))
    }

    /// The threads of the steps that runs which have ended stopped ([`run_ended`](Self::run_ended)
    /// returned them then). A server that stopped before it had stopped their turns stops them
    /// once it starts again.
    pub fn stopped_threads(&self) -> Result<Vec<StepThread>, StoreError> {
        self.db.read(|transaction| {
            let stopped = transaction
                .prepare_cached(
                    "SELECT s.thread_id, s.environment_id, s.turn_id FROM workflow_steps s \
                     JOIN workflow_runs r ON r.run_id = s.run_id \
                     WHERE r.ended_at IS NOT NULL AND s.status = 'failed' \
                       AND s.detail = r.status AND s.thread_id IS NOT NULL",
                )?
                .query_map([], |row| {
                    Ok(StepThread {
                        thread_id: row.get(0)?,
                        environment_id: row.get(1)?,
                        turn_id: row.get(2)?,
                    })
                })?
                .collect::<rusqlite::Result<_>>()?;
            Ok(stopped)
        })
    }

    /// Completes the step's attempt with its whole output, kept as its checkpoint and, cut to
    /// what a page shows, as its result. `said` is what an agent said in closing.
    pub fn step_completed(
        &self,
        run_id: &str,
        step: &str,
        attempt: u32,
        output: &Value,
        said: Option<&str>,
    ) -> Result<(), StoreError> {
        let at = self.stamp();
        self.write(|transaction| {
            running_attempt(transaction, run_id, step, attempt)?;
            complete_step(transaction, run_id, step, output, said, &at)
        })
    }

    /// Records that the step's attempt failed, and why.
    pub fn step_failed(
        &self,
        run_id: &str,
        step: &str,
        attempt: u32,
        detail: &str,
    ) -> Result<(), StoreError> {
        self.step_ended(run_id, step, attempt, StepStatus::Failed, detail)
    }

    /// Records that nobody can tell how the step's attempt ended, and why: it acted outside the
    /// server, and the server lost sight of it before it learned the outcome.
    pub fn step_interrupted(
        &self,
        run_id: &str,
        step: &str,
        attempt: u32,
        detail: &str,
    ) -> Result<(), StoreError> {
        self.step_ended(run_id, step, attempt, StepStatus::Interrupted, detail)
    }

    fn step_ended(
        &self,
        run_id: &str,
        step: &str,
        attempt: u32,
        status: StepStatus,
        detail: &str,
    ) -> Result<(), StoreError> {
        let at = self.stamp();
        self.write(|transaction| {
            running_attempt(transaction, run_id, step, attempt)?;
            transaction
                .prepare_cached(
                    "UPDATE workflow_steps SET status = ?3, detail = ?4, ended_at = ?5 \
                     WHERE run_id = ?1 AND name = ?2",
                )?
                .execute(params![
                    run_id,
                    step,
                    status.as_str(),
                    cut(detail, DETAIL_KEPT),
                    at
                ])?;
            say_doing(transaction, run_id, &at)
        })
    }

    /// Pauses the run and says why. A `held` run waits for a person to resume it; any other is
    /// resumed by itself after a rest. `false` when it already was paused, for a reason it keeps;
    /// but one that only rests waits for a person after all once a step beside the one that failed
    /// needs that.
    pub fn run_paused(&self, run_id: &str, detail: &str, held: bool) -> Result<bool, StoreError> {
        let at = self.stamp();
        self.write(|transaction| pause(transaction, run_id, detail, held, &at))
    }

    /// A paused run goes on again. `false` when it was not paused.
    pub fn run_resumed(&self, run_id: &str) -> Result<bool, StoreError> {
        let at = self.stamp();
        self.write(|transaction| resume(transaction, run_id, None, &at))
    }

    /// A paused run that `rested` long enough goes on again. `false` when it is no longer in that
    /// pause: it was resumed, or waits for a person since.
    pub fn run_rested(&self, rested: &RunSummary) -> Result<bool, StoreError> {
        let at = self.stamp();
        self.write(|transaction| resume(transaction, &rested.id, Some(&rested.updated_at), &at))
    }

    /// Ends the run, after which nothing of it changes. Its steps still running or in line fail
    /// with the outcome as their detail, its waits close and its places in pools go to the next in
    /// line. Returns the threads of the steps it stopped, whose turns the caller still has to stop.
    pub fn run_ended(
        &self,
        run_id: &str,
        outcome: Outcome,
        detail: Option<&str>,
        result: &Value,
    ) -> Result<Vec<StepThread>, StoreError> {
        let at = self.stamp();
        self.write(|transaction| end_run(transaction, run_id, outcome, detail, result, &at))
    }

    /// Pins the run, or unpins it. It stays pinned when it ends.
    pub fn pin_run(&self, run_id: &str, pinned: bool) -> Result<(), StoreError> {
        let at = self.stamp();
        self.write(|transaction| {
            let since = summary(transaction, run_id)?.pinned_at;
            let pinned = pinned.then(|| since.unwrap_or_else(|| at.clone()));
            let pinned = pinned.as_deref();
            set_shown(transaction, run_id, "tern_pinned_at", pinned, &at)
        })
    }

    /// Calls the run `title` where people see it, or what it was started with again when that is
    /// empty. Its steps' threads and its agents go on by what it was started with.
    pub fn rename_run(&self, run_id: &str, title: &str) -> Result<(), StoreError> {
        let at = self.stamp();
        let title = js_trim(cut(js_trim(title), TITLE_KEPT));
        self.write(|transaction| {
            let started = summary(transaction, run_id)?.title;
            let title = Some(title).filter(|title| !title.is_empty() && *title != started);
            set_shown(transaction, run_id, "tern_title", title, &at)
        })
    }

    /// Deletes a run that has ended, with everything kept for it but the key it was started
    /// under, which starts no other. The threads of its steps and its worktrees stay.
    pub fn delete_run(&self, run_id: &str) -> Result<(), StoreError> {
        let at = self.stamp();
        self.write(|transaction| {
            let run = summary(transaction, run_id)?;
            if !run.status.has_ended() {
                return Err(StoreError::Unfinished(run_id.to_owned()));
            }
            transaction
                .prepare_cached(
                    "INSERT INTO workflow_store (key, value_json, updated_at) \
                     VALUES (?1, ?2, ?3) ON CONFLICT (key) DO NOTHING",
                )?
                .execute(params![
                    deleted_key(&run.workflow, &run.idempotency_key),
                    json!({ "runId": run_id }).to_string(),
                    at
                ])?;
            history_changes(transaction, &at)?;
            for table in [
                "workflow_steps",
                "workflow_waits",
                "workflow_marks",
                "workflow_run_references",
                "workflow_pool_places",
                "workflow_runs",
            ] {
                transaction.execute(&format!("DELETE FROM {table} WHERE run_id = ?1"), [run_id])?;
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open(dir: &tempfile::TempDir) -> Arc<WorkflowStore> {
        WorkflowStore::new(Arc::new(Database::open(dir.path()).unwrap()))
    }

    fn second_opinion(key: &str, question: &str) -> NewRun {
        NewRun {
            workflow: "second-opinion".to_owned(),
            version: 1,
            idempotency_key: key.to_owned(),
            title: format!("Ask about {question}"),
            input: json!({ "question": question }),
            subject: Some(Subject {
                kind: "thread".to_owned(),
                key: "thread-1".to_owned(),
                address: json!({ "threadId": "thread-1" }),
                title: "Design notes".to_owned(),
                url: None,
            }),
        }
    }

    #[test]
    fn a_second_start_under_the_same_key_returns_the_first_run() {
        let dir = tempfile::tempdir().unwrap();
        let store = open(&dir);
        let (first, created) = store.start(&second_opinion("k", "caching")).unwrap();
        assert!(created);
        let mut again = second_opinion("k", "something else");
        again.version = 2;
        let (second, created) = store.start(&again).unwrap();
        assert!(!created);
        assert_eq!(second, first);
        assert_eq!(first.summary.title, "Ask about caching");
        assert_eq!(first.summary.version, 1);
        assert_eq!(first.input, json!({ "question": "caching" }));
        assert_eq!(first.summary.subject.unwrap().title, "Design notes");

        // The key is the workflow's own: another workflow starts its own run under it.
        let mut other = second_opinion("k", "caching");
        other.workflow = "implement-and-review".to_owned();
        let (other, created) = store.start(&other).unwrap();
        assert!(created);
        assert_ne!(other.summary.id, second.summary.id);

        // A run that has ended is still the one its key started: starting again reopens nothing.
        let id = first.summary.id.clone();
        store
            .run_ended(&id, Outcome::Completed, None, &json!(null))
            .unwrap();
        let (ended, created) = store.start(&second_opinion("k", "caching")).unwrap();
        assert!(!created);
        assert_eq!(ended.summary.status, RunStatus::Completed);
    }

    #[test]
    fn concurrent_starts_under_one_key_make_one_run() {
        let dir = tempfile::tempdir().unwrap();
        let store = open(&dir);
        let started: Vec<(Run, bool)> = std::thread::scope(|scope| {
            let starts: Vec<_> = (0..8)
                .map(|_| scope.spawn(|| store.start(&second_opinion("k", "caching")).unwrap()))
                .collect();
            starts
                .into_iter()
                .map(|start| start.join().unwrap())
                .collect()
        });
        assert_eq!(started.iter().filter(|(_, created)| *created).count(), 1);
        assert!(started.iter().all(|(run, _)| run == &started[0].0));
        assert_eq!(store.runs(None, 10).unwrap().len(), 1);
    }

    #[test]
    fn only_the_running_attempt_of_a_step_records_its_outcome() {
        let dir = tempfile::tempdir().unwrap();
        let store = open(&dir);
        let id = store
            .start(&second_opinion("k", "caching"))
            .unwrap()
            .0
            .summary
            .id;

        // Two starts at once are two attempts, never the same one twice.
        let mut attempts: Vec<u32> = std::thread::scope(|scope| {
            let starts: Vec<_> = (0..2)
                .map(|_| scope.spawn(|| store.step_started(&id, "answer", StepKind::Agent)))
                .collect();
            starts
                .into_iter()
                .map(|start| start.join().unwrap().unwrap())
                .collect()
        });
        attempts.sort_unstable();
        assert_eq!(attempts, [1, 2]);

        // The first attempt was superseded, so what it reports is not recorded.
        assert!(matches!(
            store.step_completed(&id, "answer", 1, &json!("late"), None),
            Err(StoreError::StaleAttempt { attempt: 1, .. })
        ));
        let thread = StepThread {
            thread_id: "thread-2".to_owned(),
            environment_id: None,
            turn_id: Some("turn-2".to_owned()),
        };
        store.step_thread(&id, "answer", 2, &thread).unwrap();

        // Of two outcomes reported at once for the running attempt, only one is recorded.
        let outcomes: Vec<bool> = std::thread::scope(|scope| {
            let done = scope.spawn(|| store.step_completed(&id, "answer", 2, &json!("yes"), None));
            let failed = scope.spawn(|| store.step_failed(&id, "answer", 2, "timed out"));
            [done, failed]
                .map(|outcome| outcome.join().unwrap().is_ok())
                .to_vec()
        });
        assert_eq!(outcomes.iter().filter(|recorded| **recorded).count(), 1);
        let step = store.steps(&id).unwrap().remove(0);
        assert_eq!(step.attempts, 2);
        assert_eq!(step.thread, Some(thread));
        let recorded_completion = outcomes[0];
        assert_eq!(
            step.status,
            if recorded_completion {
                StepStatus::Completed
            } else {
                StepStatus::Failed
            }
        );
        assert_eq!(
            store.checkpoints(&id).unwrap().len(),
            usize::from(recorded_completion)
        );

        // A completed step is never run again; a failed one is retried in its thread.
        let retried = store.step_started(&id, "answer", StepKind::Agent);
        if recorded_completion {
            assert!(matches!(retried, Err(StoreError::StepCompleted { .. })));
        } else {
            assert_eq!(retried.unwrap(), 3);
            let step = store.steps(&id).unwrap().remove(0);
            assert_eq!((step.status, step.detail), (StepStatus::Running, None));
            assert_eq!(step.thread.unwrap().thread_id, "thread-2");
        }
    }

    #[test]
    fn a_failed_write_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let store = open(&dir);
        let id = store
            .start(&second_opinion("k", "caching"))
            .unwrap()
            .0
            .summary
            .id;
        let attempt = store.step_started(&id, "answer", StepKind::Agent).unwrap();
        store
            .run_paused(&id, "The provider failed.", false)
            .unwrap();
        store.run_resumed(&id).unwrap();
        // The run's half of each write below fails after the step's half has been made.
        store
            .db
            .write(|tx| {
                tx.execute_batch(
                    "INSERT INTO workflow_waits (run_id, name, workflow, token, schema_json, \
                     opened_at) VALUES ('{id}', 'decide', 'second-opinion', 't', '{}', 'now'); \
                     CREATE TRIGGER refuse_runs BEFORE UPDATE ON workflow_runs \
                     BEGIN SELECT RAISE(ABORT, 'refused'); END; \
                     CREATE TRIGGER refuse_waits BEFORE DELETE ON workflow_waits \
                     BEGIN SELECT RAISE(ABORT, 'refused'); END;"
                        .replace("{id}", &id)
                        .as_str(),
                )
            })
            .unwrap();

        let completed = store.step_completed(&id, "answer", attempt, &json!("yes"), None);
        assert!(matches!(completed, Err(StoreError::Sqlite(_))));
        let step = store.steps(&id).unwrap().remove(0);
        assert_eq!((step.status, step.result), (StepStatus::Running, None));
        assert!(store.checkpoints(&id).unwrap().is_empty());
        assert_eq!(store.run(&id).unwrap().unwrap().summary.pauses, 1);

        store
            .db
            .write(|tx| tx.execute_batch("DROP TRIGGER refuse_runs"))
            .unwrap();
        let ended = store.run_ended(&id, Outcome::Cancelled, None, &json!(null));
        assert!(matches!(ended, Err(StoreError::Sqlite(_))));
        let run = store.run(&id).unwrap().unwrap();
        assert_eq!(
            (run.summary.status, run.summary.ended_at),
            (RunStatus::Waiting, None)
        );
        assert_eq!(store.steps(&id).unwrap()[0].status, StepStatus::Running);
    }

    #[test]
    fn a_restarted_server_resumes_from_the_checkpoints_it_kept() {
        let dir = tempfile::tempdir().unwrap();
        let long_answer = "a".repeat(STEP_RESULT_KEPT + 100);
        let (id, ended_id) = {
            let store = open(&dir);
            let id = store
                .start(&second_opinion("k", "caching"))
                .unwrap()
                .0
                .summary
                .id;
            let first = store.step_started(&id, "first", StepKind::Agent).unwrap();
            store
                .step_completed(
                    &id,
                    "first",
                    first,
                    &json!({ "answer": long_answer }),
                    Some(" Done. "),
                )
                .unwrap();
            let second = store.step_started(&id, "second", StepKind::Agent).unwrap();
            let thread = StepThread {
                thread_id: "thread-2".to_owned(),
                environment_id: None,
                turn_id: Some("turn-1".to_owned()),
            };
            store.step_thread(&id, "second", second, &thread).unwrap();
            let ended = store
                .start(&second_opinion("other", "ended"))
                .unwrap()
                .0
                .summary
                .id;
            store
                .run_ended(&ended, Outcome::Completed, None, &json!("done"))
                .unwrap();
            (id, ended)
        };

        let store = open(&dir);
        let unfinished = store.unfinished().unwrap();
        assert_eq!(unfinished.len(), 1);
        let run = &unfinished[0];
        assert_eq!(run.summary.id, id);
        assert_ne!(run.summary.id, ended_id);
        assert_eq!(
            (
                run.summary.version,
                run.summary.engine.as_str(),
                run.summary.status
            ),
            (1, ENGINE, RunStatus::Waiting)
        );
        assert_eq!(run.input, json!({ "question": "caching" }));

        // The checkpoint holds the whole output; the result a page shows is cut.
        let checkpoints = store.checkpoints(&id).unwrap();
        assert_eq!(
            checkpoints,
            [(
                "first".to_owned(),
                Checkpoint {
                    output: json!({ "answer": long_answer })
                }
            )]
        );
        let steps = store.steps(&id).unwrap();
        let shown = steps[0].result.as_ref().unwrap().as_str().unwrap();
        assert!(shown.ends_with('…'));
        assert_eq!(shown.chars().count(), STEP_RESULT_KEPT + 1);
        assert_eq!(steps[0].said.as_deref(), Some("Done."));

        // The step a restart cut short is still running, with the thread it was in.
        assert_eq!(steps[1].name, "second");
        assert_eq!(steps[1].status, StepStatus::Running);
        assert_eq!(
            steps[1].thread.as_ref().unwrap().turn_id.as_deref(),
            Some("turn-1")
        );
        assert_eq!(
            store.step_started(&id, "second", StepKind::Agent).unwrap(),
            2
        );
    }

    #[test]
    fn an_ended_run_refuses_every_change() {
        let dir = tempfile::tempdir().unwrap();
        let store = open(&dir);
        let id = store
            .start(&second_opinion("k", "caching"))
            .unwrap()
            .0
            .summary
            .id;
        let attempt = store.step_started(&id, "answer", StepKind::Agent).unwrap();
        let thread = StepThread {
            thread_id: "thread-1".to_owned(),
            environment_id: Some("vps".to_owned()),
            turn_id: Some("turn-1".to_owned()),
        };
        store.step_thread(&id, "answer", attempt, &thread).unwrap();
        let other = store.step_started(&id, "compare", StepKind::Step).unwrap();
        store
            .step_completed(&id, "compare", other, &json!("same"), None)
            .unwrap();

        // Ending stops the step still running and gives back its turn to stop.
        let stopped = store
            .run_ended(
                &id,
                Outcome::Cancelled,
                Some("Cancelled by you."),
                &json!(null),
            )
            .unwrap();
        assert_eq!(stopped, [thread]);
        let ended = store.run(&id).unwrap().unwrap();
        let steps = store.steps(&id).unwrap();

        fn ended_error<T>(result: Result<T, StoreError>) -> bool {
            matches!(
                result,
                Err(StoreError::Ended {
                    status: RunStatus::Cancelled,
                    ..
                })
            )
        }
        assert!(ended_error(store.step_started(
            &id,
            "answer",
            StepKind::Agent
        )));
        assert!(ended_error(store.step_started(&id, "new", StepKind::Step)));
        assert!(ended_error(store.step_thread(
            &id,
            "answer",
            attempt,
            &stopped[0]
        )));
        assert!(ended_error(store.step_completed(
            &id,
            "answer",
            attempt,
            &json!(1),
            None
        )));
        assert!(ended_error(
            store.step_failed(&id, "answer", attempt, "late")
        ));
        assert!(ended_error(store.run_paused(&id, "late", false)));
        assert!(ended_error(store.run_resumed(&id)));
        assert!(ended_error(store.run_ended(
            &id,
            Outcome::Completed,
            None,
            &json!(1)
        )));

        assert_eq!(store.run(&id).unwrap().unwrap(), ended);
        assert_eq!(store.steps(&id).unwrap(), steps);
        assert_eq!(ended.summary.detail.as_deref(), Some("Cancelled by you."));
        assert_eq!(
            steps
                .iter()
                .map(|step| (step.status, step.detail.as_deref()))
                .collect::<Vec<_>>(),
            [
                (StepStatus::Failed, Some("cancelled")),
                (StepStatus::Completed, None)
            ]
        );
        assert!(store.unfinished().unwrap().is_empty());
    }

    #[test]
    fn a_paused_run_keeps_its_pause_until_it_is_resumed() {
        let dir = tempfile::tempdir().unwrap();
        let store = open(&dir);
        let id = store
            .start(&second_opinion("k", "caching"))
            .unwrap()
            .0
            .summary
            .id;
        let attempt = store.step_started(&id, "answer", StepKind::Agent).unwrap();
        assert!(
            store
                .run_paused(&id, "The provider failed.", false)
                .unwrap()
        );
        assert!(!store.run_paused(&id, "Again.", false).unwrap());
        // A step beside the one that failed is no progress past it.
        store
            .step_completed(&id, "answer", attempt, &json!("yes"), None)
            .unwrap();
        let paused = store.run(&id).unwrap().unwrap().summary;
        assert_eq!(
            (paused.status, paused.pauses, paused.detail.as_deref()),
            (RunStatus::Paused, 1, Some("The provider failed."))
        );

        // A step that needs a person takes over from the rest, whose end then resumes nothing.
        assert!(!store.run_paused(&id, "Check its work.", true).unwrap());
        let held = store.run(&id).unwrap().unwrap().summary;
        assert_eq!(
            (held.held, held.pauses, held.detail.as_deref()),
            (true, 1, Some("Check its work."))
        );
        assert!(!store.run_rested(&paused).unwrap());

        assert!(store.run_resumed(&id).unwrap());
        assert!(!store.run_resumed(&id).unwrap());
        let next = store.step_started(&id, "compare", StepKind::Step).unwrap();
        store
            .step_completed(&id, "compare", next, &json!("same"), None)
            .unwrap();
        let resumed = store.run(&id).unwrap().unwrap().summary;
        assert_eq!((resumed.status, resumed.pauses), (RunStatus::Running, 0));
    }

    #[test]
    fn only_an_ended_run_can_be_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let store = open(&dir);
        let id = store
            .start(&second_opinion("k", "caching"))
            .unwrap()
            .0
            .summary
            .id;
        let attempt = store.step_started(&id, "answer", StepKind::Agent).unwrap();
        assert!(matches!(
            store.delete_run(&id),
            Err(StoreError::Unfinished(_))
        ));
        store
            .step_completed(&id, "answer", attempt, &json!("yes"), None)
            .unwrap();
        store
            .run_ended(&id, Outcome::Completed, None, &json!("yes"))
            .unwrap();
        store.delete_run(&id).unwrap();
        assert_eq!(store.run(&id).unwrap(), None);
        assert!(store.steps(&id).unwrap().is_empty());
        assert!(matches!(store.delete_run(&id), Err(StoreError::NoRun(_))));
        // What started it does not start it again, also after a restart.
        for store in [store, open(&dir)] {
            let again = store.start(&second_opinion("k", "caching"));
            assert!(matches!(again, Err(StoreError::Deleted(_))));
        }
        assert!(
            open(&dir)
                .start(&second_opinion("k2", "caching"))
                .unwrap()
                .1
        );
    }

    #[test]
    fn a_pin_and_a_name_outlive_a_restart_and_change_nothing_else() {
        let dir = tempfile::tempdir().unwrap();
        let store = open(&dir);
        let started = store.start(&second_opinion("k", "caching")).unwrap().0;
        let started = started.summary;
        store.pin_run(&started.id, true).unwrap();
        store
            .rename_run(&started.id, "  Cache the reads \n")
            .unwrap();
        drop(store);

        let store = open(&dir);
        let kept = store.run(&started.id).unwrap().unwrap().summary;
        assert_eq!(kept.renamed.as_deref(), Some("Cache the reads"));
        assert!(kept.pinned_at.is_some());
        let as_before = RunSummary {
            renamed: None,
            pinned_at: None,
            ..kept.clone()
        };
        assert_eq!(as_before, started);

        // Both can change once it has ended too.
        store
            .run_ended(&started.id, Outcome::Completed, None, &json!("yes"))
            .unwrap();
        store.pin_run(&started.id, true).unwrap();
        let ended = store.run(&started.id).unwrap().unwrap().summary;
        assert_eq!(ended.pinned_at, kept.pinned_at);
        store.pin_run(&started.id, false).unwrap();
        for title in [" ", started.title.as_str()] {
            store.rename_run(&started.id, "Reads").unwrap();
            store.rename_run(&started.id, title).unwrap();
            let kept = store.run(&started.id).unwrap().unwrap().summary;
            assert_eq!((kept.renamed, kept.pinned_at), (None, None), "{title:?}");
        }
        for changed in [store.pin_run("gone", true), store.rename_run("gone", "a")] {
            assert!(matches!(changed, Err(StoreError::NoRun(_))));
        }
    }

    #[test]
    fn a_checkpoint_in_a_newer_format_is_not_read_as_this_one() {
        let dir = tempfile::tempdir().unwrap();
        let store = open(&dir);
        let id = store
            .start(&second_opinion("k", "caching"))
            .unwrap()
            .0
            .summary
            .id;
        let attempt = store.step_started(&id, "answer", StepKind::Agent).unwrap();
        store
            .step_completed(&id, "answer", attempt, &json!("yes"), None)
            .unwrap();
        store
            .db
            .write(|tx| {
                tx.execute(
                    "UPDATE workflow_steps SET tern_checkpoint_json = '{\"format\":2}'",
                    [],
                )
            })
            .unwrap();
        assert!(matches!(
            store.checkpoints(&id),
            Err(StoreError::Unreadable(_))
        ));
    }
}
