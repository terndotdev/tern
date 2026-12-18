//! A message after a provider switch: `dispatchMessage` when the thread's active provider thread
//! belongs to another provider instance than its selection. The run goes to the instance's latest
//! root provider thread, or to a new one, and carries a handoff of the runs that thread has not
//! seen (`providerSwitchHandoff`): a `full_thread_summary` for a thread with no native
//! conversation, else `delta_since_target_last_seen`. The start delivers it ahead of the user's
//! text, as it delivers every handoff pending for its run.
//!
//! The bridge prepares the handoff (`prepareProviderHandoff`), so `Turns::prepare_switch` does it
//! before the message is decided, and the decision takes it while the thread still reads the
//! same (`Prepared::matches`).
//!
//! What a switch decides of the runs and provider threads read is `tern-server-threads-model`'s
//! `turns::switch`; this reads them, asks the target instance for its capabilities and has the
//! bridge prepare the handoff.

use rusqlite::Transaction;
use serde_json::{Map, Value, json};
pub use tern_server_threads_model::turns::switch::Switch;
use tern_server_threads_model::turns::switch::{self as decide, unsupported, unsupported_error};

use super::Turns;
use super::rollback::{provider_turn_for_run, record, records};
use crate::threads::thread::{self, iso};

type Record = Map<String, Value>;

fn text<'a>(record: &'a Record, key: &str) -> Option<&'a str> {
    record.get(key).and_then(Value::as_str)
}

/// Reads what a switch to `instance` hands over. Own mode refuses threads with a fresh context,
/// so the context boundary is the thread's start.
pub fn read(
    transaction: &Transaction<'_>,
    thread_id: &str,
    instance: &str,
) -> rusqlite::Result<Switch> {
    let runs = records(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_runs WHERE thread_id = ?1 \
         ORDER BY ordinal ASC",
        [thread_id],
    )?;
    let roots = records(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_provider_threads \
         WHERE thread_id = ?1 AND provider_instance_id = ?2 AND owner_node_id IS NULL",
        [thread_id, instance],
    )?;
    let boundary = super::boundary::ordinal_of(transaction, thread_id)?;
    decide::switch(runs, roots, thread_id, boundary, |attempt| {
        transaction
            .prepare_cached(
                "SELECT EXISTS (SELECT 1 FROM orchestration_v2_projection_provider_turns \
                 WHERE thread_id = ?1 AND run_attempt_id = ?2 \
                   AND json_extract(payload_json, '$.promptDropped') IS NOT 1)",
            )?
            .query_row([thread_id, attempt], |row| row.get(0))
    })
}

/// `readHandoffItems` for the covered runs.
fn items(
    transaction: &Transaction<'_>,
    thread_id: &str,
    run_ids: &[String],
) -> rusqlite::Result<Vec<Record>> {
    records(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_turn_items WHERE thread_id = ?1 \
           AND run_id IN (SELECT value FROM json_each(?2)) \
         ORDER BY ordinal ASC, turn_item_id ASC",
        rusqlite::params![thread_id, json!(run_ids).to_string()],
    )
}

/// `contextSourcePointForRun`.
pub fn source_point(
    transaction: &Transaction<'_>,
    thread_id: &str,
    run: &Record,
) -> rusqlite::Result<Value> {
    let provider_thread = match text(run, "providerThreadId") {
        None => None,
        Some(id) => record(
            transaction,
            "SELECT payload_json FROM orchestration_v2_projection_provider_threads \
             WHERE provider_thread_id = ?1",
            [id],
        )?,
    };
    let provider_turn = provider_turn_for_run(transaction, thread_id, run)?;
    Ok(decide::source_point(
        thread_id,
        run,
        provider_thread.as_ref(),
        provider_turn.as_ref(),
    ))
}

/// A switch's handoff, prepared before the message is decided.
pub use tern_server_threads_model::turns::admit::PreparedSwitch as Prepared;

/// What preparing reads: the switch, the next run's ordinal and the covered runs' items.
struct Reading {
    switch: Switch,
    ordinal: i64,
    instance: String,
    items: Vec<Record>,
}

fn reading(transaction: &Transaction<'_>, thread_id: &str) -> rusqlite::Result<Option<Reading>> {
    let Some(Ok(thread)) = thread::read(transaction, thread_id)? else {
        return Ok(None);
    };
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
    let active_instance = active
        .as_ref()
        .and_then(|active| text(active, "providerInstanceId"));
    if !decide::switches(&instance, active_instance) {
        return Ok(None);
    }
    let switch = read(transaction, thread_id, &instance)?;
    if switch.covered.is_empty() {
        return Ok(None);
    }
    let ordinal = switch.next_ordinal();
    let items = items(transaction, thread_id, &switch.covered_ids())?;
    Ok(Some(Reading {
        switch,
        ordinal,
        instance,
        items,
    }))
}

impl Turns {
    /// Prepares the handoff a message after a provider switch carries; `None` when the message
    /// hands nothing over, as a fresh one never does.
    pub async fn prepare_switch(
        &self,
        thread_id: &str,
        fresh: bool,
    ) -> Result<Option<Prepared>, String> {
        if fresh {
            return Ok(None);
        }
        let db = self.db.clone();
        let read_thread = thread_id.to_owned();
        let Some(reading) =
            tokio::task::spawn_blocking(move || db.read(|tx| reading(tx, &read_thread)))
                .await
                .map_err(|error| error.to_string())?
                .map_err(|error: rusqlite::Error| error.to_string())?
        else {
            return Ok(None);
        };
        let Reading {
            switch,
            ordinal,
            instance,
            items,
        } = reading;
        // `ensureContextHandoff`.
        let capabilities = self
            .capabilities(&instance)
            .await
            .map_err(|error| error.to_string())?;
        if let Some(detail) = unsupported(&capabilities["context"], switch.needs_full_context()) {
            return Err(unsupported_error(&instance, detail));
        }
        let run_id = super::ids::run(thread_id, ordinal);
        let target = match &switch.target {
            Some(target) => text(target, "id").unwrap_or_default().to_owned(),
            None => {
                use super::intake::Providers;
                let driver = self.driver(&instance)?;
                super::ids::provider_thread(&driver, &format!("pending:{run_id}"))
            }
        };
        #[expect(
            clippy::expect_used,
            reason = "read only builds covered runs when latest exists and the empty case returned earlier"
        )]
        let latest = switch.latest.as_ref().expect("covered runs have a latest");
        let (first, last) = switch.covered_span();
        let created_at = iso(jiff::Timestamp::now().as_millisecond());
        let run_values: Vec<Value> = switch.runs.iter().cloned().map(Value::Object).collect();
        let item_values: Vec<Value> = items.into_iter().map(Value::Object).collect();
        let prepared = super::handoff::prepare_provider_handoff(super::handoff::PrepareInput {
            thread_id,
            source_thread_id: None,
            target_run_id: &run_id,
            transfer_type: Some("provider_handoff"),
            transfer_id: None,
            from_provider_thread_ids: switch
                .from_provider_thread_ids()
                .into_iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect(),
            to_provider_thread_id: &target,
            from_provider_instance_id: text(latest, "providerInstanceId").unwrap_or_default(),
            to_provider_instance_id: &instance,
            covered_from: first,
            covered_to: last,
            strategy: switch.strategy(),
            runs: &run_values,
            items: &item_values,
            created_at: &created_at,
        });
        Ok(Some(Prepared {
            ordinal,
            covered: switch.covered_ids(),
            target,
            transfer_id: prepared.transfer_id,
            handoff: prepared.handoff,
        }))
    }
}
