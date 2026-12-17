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

use rusqlite::Transaction;
use serde_json::{Map, Value, json};

use super::Turns;
use super::rollback::{provider_turn_for_run, record, records};
use crate::threads::thread::{self, iso};

type Record = Map<String, Value>;

fn text<'a>(record: &'a Record, key: &str) -> Option<&'a str> {
    record.get(key).and_then(Value::as_str)
}

fn ordinal_of(record: &Record) -> i64 {
    record
        .get("ordinal")
        .and_then(Value::as_i64)
        .unwrap_or_default()
}

/// `isHandoffSourceRun`: a run that reached its provider.
fn is_handoff_source(run: &Record) -> bool {
    match text(run, "status") {
        Some("completed" | "failed" | "interrupted") => true,
        // A queued request cancelled before it started never reached any provider.
        Some("cancelled") => !run.get("startedAt").is_none_or(Value::is_null),
        _ => false,
    }
}

/// What a switch reads of the thread.
pub struct Switch {
    /// The provider thread the run goes to (`rootProviderThreadsForProvider(…)[0]`); `None` for
    /// a new one.
    pub target: Option<Record>,
    /// The runs the handoff covers, oldest first.
    pub covered: Vec<Record>,
    /// The latest run that reached a provider.
    pub latest: Option<Record>,
    /// The latest run the target thread took (`lastDeliveredRunForProviderThread`).
    pub target_last: Option<Record>,
    pub runs: Vec<Record>,
}

impl Switch {
    /// Whether the target has no native conversation to add a delta to.
    pub fn needs_full_context(&self) -> bool {
        self.target
            .as_ref()
            .is_none_or(|target| target.get("nativeThreadRef").is_none_or(Value::is_null))
    }

    pub fn strategy(&self) -> &'static str {
        if self.needs_full_context() {
            "full_thread_summary"
        } else {
            "delta_since_target_last_seen"
        }
    }

    pub fn covered_ids(&self) -> Vec<String> {
        self.covered
            .iter()
            .filter_map(|run| text(run, "id").map(str::to_owned))
            .collect()
    }

    /// The provider threads the covered runs ran on, each once.
    pub fn from_provider_thread_ids(&self) -> Vec<Value> {
        let mut ids: Vec<Value> = Vec::new();
        for run in &self.covered {
            if let Some(id) = run.get("providerThreadId").filter(|id| !id.is_null())
                && !ids.contains(id)
            {
                ids.push(id.clone());
            }
        }
        ids
    }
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
    let mut roots = records(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_provider_threads \
         WHERE thread_id = ?1 AND provider_instance_id = ?2 AND owner_node_id IS NULL",
        [thread_id, instance],
    )?;
    let boundary = super::boundary::ordinal_of(transaction, thread_id)?;
    roots.retain(|candidate| {
        text(candidate, "appThreadId") == Some(thread_id)
            && !super::boundary::predates(candidate, boundary)
    });
    roots.sort_by(|left, right| {
        let last = |thread: &Record| {
            thread
                .get("lastRunOrdinal")
                .and_then(Value::as_i64)
                .unwrap_or(0)
        };
        let updated = |thread: &Record| {
            text(thread, "updatedAt")
                .and_then(thread::parse_millis)
                .unwrap_or(0)
        };
        last(right)
            .cmp(&last(left))
            .then(updated(right).cmp(&updated(left)))
    });
    let target = roots.into_iter().next();
    let mut target_last = None;
    if let Some(target) = &target {
        for run in runs.iter().rev() {
            if !is_handoff_source(run) || run.get("providerThreadId") != target.get("id") {
                continue;
            }
            let delivered = text(run, "status") == Some("completed")
                || match text(run, "activeAttemptId") {
                    None => false,
                    Some(attempt) => transaction
                        .prepare_cached(
                            "SELECT EXISTS (SELECT 1 FROM orchestration_v2_projection_provider_turns \
                             WHERE thread_id = ?1 AND run_attempt_id = ?2 \
                               AND json_extract(payload_json, '$.promptDropped') IS NOT 1)",
                        )?
                        .query_row([thread_id, attempt], |row| row.get(0))?,
                };
            if delivered {
                target_last = Some(run.clone());
                break;
            }
        }
    }
    let latest = runs.iter().rfind(|run| is_handoff_source(run)).cloned();
    let covered = match &latest {
        None => Vec::new(),
        Some(latest) => {
            let after = target_last.as_ref().map_or(0, ordinal_of);
            runs.iter()
                .filter(|run| {
                    is_handoff_source(run)
                        && ordinal_of(run) >= boundary
                        && ordinal_of(run) > after
                        && ordinal_of(run) <= ordinal_of(latest)
                })
                .cloned()
                .collect()
        }
    };
    Ok(Switch {
        target,
        covered,
        latest,
        target_last,
        runs,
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
    let mut point = Map::new();
    point.insert("threadId".into(), json!(thread_id));
    point.insert("runId".into(), run["id"].clone());
    if let Some(checkpoint) = run.get("checkpointId").filter(|id| !id.is_null()) {
        point.insert("checkpointId".into(), checkpoint.clone());
    }
    let provider_thread = match text(run, "providerThreadId") {
        None => None,
        Some(id) => record(
            transaction,
            "SELECT payload_json FROM orchestration_v2_projection_provider_threads \
             WHERE provider_thread_id = ?1",
            [id],
        )?,
    };
    if let Some(reference) = provider_thread
        .as_ref()
        .and_then(|thread| thread.get("nativeThreadRef"))
        .filter(|reference| !reference.is_null())
    {
        point.insert("providerThreadRef".into(), reference.clone());
    }
    if let Some(reference) = provider_turn_for_run(transaction, thread_id, run)?
        .as_ref()
        .and_then(|turn| turn.get("nativeTurnRef"))
        .filter(|reference| !reference.is_null())
    {
        point.insert("providerTurnRef".into(), reference.clone());
    }
    Ok(Value::Object(point))
}

/// A switch's handoff, prepared before the message is decided.
#[derive(Debug, Clone, PartialEq)]
pub struct Prepared {
    /// The ordinal of the run it was prepared for.
    pub ordinal: i64,
    pub covered: Vec<String>,
    /// The provider thread it hands the conversation to.
    pub target: String,
    pub transfer_id: Value,
    pub handoff: Value,
}

impl Prepared {
    /// Whether it still fits the run the message makes.
    pub fn matches(&self, ordinal: i64, switch: &Switch, target: &str) -> bool {
        self.ordinal == ordinal && self.covered == switch.covered_ids() && self.target == target
    }
}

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
        .and_then(|active| text(active, "providerInstanceId"))
        .map(str::to_owned);
    if active_instance.is_none_or(|active| active == instance) {
        return Ok(None);
    }
    let switch = read(transaction, thread_id, &instance)?;
    if switch.covered.is_empty() {
        return Ok(None);
    }
    let ordinal = switch.runs.iter().map(ordinal_of).max().unwrap_or(0) + 1;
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
        let context = &capabilities["context"];
        let full = switch.needs_full_context();
        let unsupported = if context["canConsumeHandoffSummaries"] != true {
            Some("providerInstanceId cannot consume handoff summaries")
        } else if context["acceptsSyntheticUserContext"] != true {
            Some("providerInstanceId cannot receive synthetic user context")
        } else if !full && context["supportsDeltaHandoff"] != true {
            Some("providerInstanceId does not support delta handoff")
        } else if full && context["supportsFullThreadHandoff"] != true {
            Some("providerInstanceId does not support full-thread handoff")
        } else {
            None
        };
        if let Some(detail) = unsupported {
            return Err(format!(
                "Provider instance {instance} does not support context_handoff: {detail}"
            ));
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
        let (first, last) = (
            switch.covered.first().map_or(0, ordinal_of),
            switch.covered.last().map_or(0, ordinal_of),
        );
        let created_at = iso(jiff::Timestamp::now().as_millisecond());
        let run_values: Vec<Value> = switch.runs.iter().cloned().map(Value::Object).collect();
        let item_values: Vec<Value> = items.into_iter().map(Value::Object).collect();
        let prepared =
            super::handoff_budget::prepare_provider_handoff(super::handoff_budget::PrepareInput {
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
