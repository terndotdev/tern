//! How the run a message asked for ends, which a scheduled task and a workflow's agent step both
//! follow: `waitForThread` for one message's run, past the runs that continue it after a restart.

use std::sync::Arc;

use rusqlite::{OptionalExtension, Transaction, params};
use serde_json::{Map, Value};
use tern_server_store::db::Database;

/// A thread's run, as it is recorded.
pub(crate) type Run = Map<String, Value>;

/// Why a message has no run of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Missing {
    /// Its thread is gone.
    Thread,
    /// The thread has no run the message asked for.
    Run,
    /// The message was steered into another run, which ends for its own message.
    Joined,
}

/// How a run ended.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Ended {
    Completed,
    /// With what the provider said went wrong, when it said anything.
    Failed(Option<Value>),
    /// Stopped while it ran.
    Interrupted,
    Cancelled,
    RolledBack,
}

/// Where the run a message asked for stands.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Followed {
    Missing(Missing),
    /// It goes on, or a restart cut it and the server is about to continue it (`continuing`).
    Pending {
        run: Run,
        continuing: bool,
    },
    Ended {
        run: Run,
        how: Ended,
    },
}

/// A text field of a run.
pub(crate) fn text<'a>(run: &'a Run, key: &str) -> Option<&'a str> {
    run.get(key).and_then(Value::as_str)
}

/// Where the run that the message `message_id` asked for stands, following a run a restart cut to
/// the run that continues it.
pub(crate) fn followed(
    transaction: &Transaction<'_>,
    thread_id: &str,
    message_id: &str,
) -> rusqlite::Result<Followed> {
    let deleted: Option<bool> = transaction
        .prepare_cached(
            "SELECT deleted_at IS NOT NULL FROM orchestration_v2_projection_threads \
             WHERE thread_id = ?1",
        )?
        .query_row([thread_id], |row| row.get(0))
        .optional()?;
    if deleted.is_none_or(|deleted| deleted) {
        return Ok(Followed::Missing(Missing::Thread));
    }
    let runs = tern_server_threads::threads::control::runs(transaction, thread_id)?;
    let Some(dispatched) = runs
        .iter()
        .find(|run| text(run, "userMessageId") == Some(message_id))
    else {
        return Ok(Followed::Missing(Missing::Run));
    };
    // `latestRestartContinuation`.
    let mut run = dispatched;
    while let Some(next) = runs
        .iter()
        .filter(|candidate| text(candidate, "restartContinuationOfRunId") == text(run, "id"))
        .max_by_key(|candidate| candidate.get("ordinal").and_then(Value::as_i64))
    {
        run = next;
    }
    let dispatched = text(dispatched, "id").map(str::to_owned);
    let run = run.clone();
    let status = text(&run, "status").unwrap_or_default();
    if !matches!(
        status,
        "completed" | "failed" | "cancelled" | "interrupted" | "rolled_back"
    ) {
        return Ok(Followed::Pending {
            run,
            continuing: false,
        });
    }
    let run_id = text(&run, "id").unwrap_or_default();
    let continuing: bool = transaction
        .prepare_cached(
            "SELECT EXISTS (SELECT 1 FROM orchestration_v2_effect_outbox \
             WHERE effect_id = ?1 AND status IN ('pending', 'running'))",
        )?
        .query_row([format!("effect:restart-continuation:{run_id}")], |row| {
            row.get(0)
        })?;
    if continuing {
        return Ok(Followed::Pending {
            run,
            continuing: true,
        });
    }
    let how = match status {
        "completed" => Ended::Completed,
        "failed" => Ended::Failed(failure(transaction, &run)?),
        "interrupted" => Ended::Interrupted,
        "cancelled" => {
            // A queued message promoted to a steer cancels its run and joins the active one.
            let message_run: Option<String> = transaction
                .prepare_cached(
                    "SELECT json_extract(payload_json, '$.runId') \
                     FROM orchestration_v2_projection_messages \
                     WHERE thread_id = ?1 AND message_id = ?2",
                )?
                .query_row([thread_id, message_id], |row| row.get(0))
                .optional()?
                .flatten();
            if message_run != dispatched {
                return Ok(Followed::Missing(Missing::Joined));
            }
            Ended::Cancelled
        }
        _ => Ended::RolledBack,
    };
    Ok(Followed::Ended { run, how })
}

/// What went wrong with a run that failed, as its provider reported it.
fn failure(transaction: &Transaction<'_>, run: &Run) -> rusqlite::Result<Option<Value>> {
    let failure: Option<String> = transaction
        .prepare_cached(
            "SELECT json_extract(payload_json, '$.failure') \
             FROM orchestration_v2_projection_turn_items \
             WHERE run_id = ?1 AND node_id = ?2 AND type = 'error' AND status = 'failed' \
             ORDER BY updated_at DESC, ordinal DESC, turn_item_id DESC LIMIT 1",
        )?
        .query_row(
            params![
                text(run, "id").unwrap_or_default(),
                text(run, "rootNodeId").unwrap_or_default()
            ],
            |row| row.get(0),
        )
        .optional()?
        .flatten();
    Ok(failure.and_then(|failure| serde_json::from_str(&failure).ok()))
}

/// What `read` finds in the database, looking now and after each change until there is something.
/// `Ok(None)` once the database is closed.
pub(crate) async fn read_until<T: Send + 'static>(
    db: &Arc<Database>,
    read: impl Fn(&Transaction<'_>) -> rusqlite::Result<Option<T>> + Send + Sync + 'static,
) -> Result<Option<T>, String> {
    let read = Arc::new(read);
    let mut changes = db.changes();
    changes.borrow_and_update();
    loop {
        let (db, read) = (db.clone(), read.clone());
        let found = tokio::task::spawn_blocking(move || db.read(|transaction| read(transaction)))
            .await
            .map_err(|error| error.to_string())?
            .map_err(|error: rusqlite::Error| error.to_string())?;
        if found.is_some() {
            return Ok(found);
        }
        if changes.changed().await.is_err() {
            return Ok(None);
        }
    }
}
