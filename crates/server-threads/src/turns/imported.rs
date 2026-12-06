//! Threads imported from V1 transcripts (`historyOrigin: "v1_import"`): their transcript has no
//! runs and no provider thread, so the first turn that starts a provider thread without native
//! history gets it as a handoff (`shouldPrepareLegacyImportHandoff` and
//! `ContextHandoffService.prepareLegacyImport`), prepared through the bridge before the message
//! is decided.

use rusqlite::Transaction;
use serde_json::{Map, Value};

use super::rollback::records;
use crate::threads::control;
use crate::threads::thread::{self, iso};

type Record = Map<String, Value>;

fn text<'a>(record: &'a Record, key: &str) -> Option<&'a str> {
    record.get(key).and_then(Value::as_str)
}

/// A handoff prepared for a message to an imported thread.
#[derive(Debug, Clone, PartialEq)]
pub struct Prepared {
    /// The ordinal of the run it was prepared for.
    pub ordinal: i64,
    /// The provider thread it was prepared for.
    pub target: String,
    pub handoff: Value,
}

/// What a message to an imported thread needs handed over, when it starts a turn now.
pub struct Need {
    pub ordinal: i64,
    pub instance: String,
    /// The conversation's provider thread on the selected instance, when there is one.
    pub reused: Option<String>,
    /// The transcript's items (`readHandoffItems(thread, [null])`).
    pub items: Vec<Record>,
}

/// Whether the thread was imported and no run of it has completed: upstream's
/// `latestCompletedRun === undefined` with the import's items in its context.
pub fn before_first_completed_run(
    transaction: &Transaction<'_>,
    thread_id: &str,
) -> rusqlite::Result<bool> {
    let Some(Ok(thread)) = thread::read(transaction, thread_id)? else {
        return Ok(false);
    };
    if thread.text("historyOrigin") != Some("v1_import") {
        return Ok(false);
    }
    let runs = control::runs(transaction, thread_id)?;
    Ok(!runs
        .iter()
        .any(|run| text(run, "status") == Some("completed"))
        && super::boundary::ordinal_of(transaction, thread_id)? == 0)
}

/// `legacyImportRecoveryHandoff` at a queued run's start: a turn without native history before
/// the first completed run would carry the transcript, which only the bridge can prepare.
pub fn owed_to(
    transaction: &Transaction<'_>,
    thread_id: &str,
    provider_thread: &Record,
) -> rusqlite::Result<bool> {
    if !provider_thread
        .get("nativeThreadRef")
        .is_none_or(Value::is_null)
        || !before_first_completed_run(transaction, thread_id)?
    {
        return Ok(false);
    }
    transaction
        .prepare_cached(
            "SELECT EXISTS (SELECT 1 FROM orchestration_v2_projection_turn_items \
             WHERE thread_id = ?1 AND run_id IS NULL)",
        )?
        .query_row([thread_id], |row| row.get(0))
}

/// `shouldPrepareLegacyImportHandoff` for a message that starts its turn on the thread's own
/// provider instance: no run completed, no fresh context since the import, and no native
/// history on the provider thread it continues.
pub fn need(transaction: &Transaction<'_>, thread_id: &str) -> rusqlite::Result<Option<Need>> {
    if !before_first_completed_run(transaction, thread_id)? {
        return Ok(None);
    }
    let Some(Ok(thread)) = thread::read(transaction, thread_id)? else {
        return Ok(None);
    };
    let runs = control::runs(transaction, thread_id)?;
    // A message behind a run under way queues and starts later.
    if runs.iter().any(control::is_active) {
        return Ok(None);
    }
    let Some(instance) = thread
        .get("modelSelection")
        .and_then(|selection| selection["instanceId"].as_str())
        .map(str::to_owned)
    else {
        return Ok(None);
    };
    let active = super::boundary::conversation_provider_thread(
        transaction,
        thread_id,
        thread.text("activeProviderThreadId"),
    )?;
    let reused = match &active {
        None => None,
        // A provider switch, which own mode refuses for an imported thread before its first
        // completed run.
        Some(active) if text(active, "providerInstanceId") != Some(instance.as_str()) => {
            return Ok(None);
        }
        Some(active) if !active.get("nativeThreadRef").is_none_or(Value::is_null) => {
            return Ok(None);
        }
        Some(active) => text(active, "id").map(str::to_owned),
    };
    let items = records(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_turn_items \
         WHERE thread_id = ?1 AND run_id IS NULL ORDER BY ordinal ASC, turn_item_id ASC",
        [thread_id],
    )?;
    if items.is_empty() {
        return Ok(None);
    }
    let ordinal = runs
        .iter()
        .filter_map(|run| run.get("ordinal").and_then(Value::as_i64))
        .max()
        .unwrap_or(0)
        + 1;
    Ok(Some(Need {
        ordinal,
        instance,
        reused,
        items,
    }))
}

impl super::Turns {
    /// The handoff a message to an imported thread carries, when its turn starts now.
    pub async fn prepare_import(
        &self,
        thread_id: &str,
        fresh: bool,
    ) -> Result<Option<Prepared>, String> {
        if fresh {
            return Ok(None);
        }
        let db = self.db.clone();
        let read_thread = thread_id.to_owned();
        let Some(need) = tokio::task::spawn_blocking(move || db.read(|tx| need(tx, &read_thread)))
            .await
            .map_err(|error| error.to_string())?
            .map_err(|error: rusqlite::Error| error.to_string())?
        else {
            return Ok(None);
        };
        let run_id = super::ids::run(thread_id, need.ordinal);
        let target = match need.reused {
            Some(id) => id,
            None => {
                use super::intake::Providers;
                let driver = self.driver(&need.instance)?;
                super::ids::provider_thread(&driver, &format!("pending:{run_id}"))
            }
        };
        let created_at = iso(jiff::Timestamp::now().as_millisecond());
        let item_values: Vec<Value> = need.items.into_iter().map(Value::Object).collect();
        let handoff = super::handoff_budget::prepare_legacy_import(
            thread_id,
            &run_id,
            &target,
            &need.instance,
            &item_values,
            &created_at,
        );
        Ok(Some(Prepared {
            ordinal: need.ordinal,
            target,
            handoff,
        }))
    }
}
