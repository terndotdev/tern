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

use std::sync::Arc;

use rusqlite::Transaction;
use serde_json::{Map, Value, json};
pub use tern_server_threads_model::turns::switch::Switch;
use tern_server_threads_model::turns::switch::{self as decide, unsupported, unsupported_error};

use super::Turns;
use super::intake::{Message, Providers};
use super::rollback::{provider_turn_for_run, record, records};
use crate::threads::thread::{self, iso};

type Record = Map<String, Value>;

fn text<'a>(record: &'a Record, key: &str) -> Option<&'a str> {
    record.get(key).and_then(Value::as_str)
}

/// Reads what a switch to `instance` hands over since the last fresh context.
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

/// An isolated account switch starts a new conversation even when returning to an
/// instance that already has a native thread. Check the stored conversation,
/// not the most recent selection (which can change twice before a send).
#[derive(PartialEq)]
pub(crate) struct AccountSwitch {
    codex: bool,
    source: String,
    target: String,
}

fn shadow(id: &str) -> bool {
    id.strip_prefix("codex_shadow_").is_some_and(|value| {
        uuid::Uuid::parse_str(value).is_ok_and(|id| {
            id.get_version_num() == 4
                && id.get_variant() == uuid::Variant::RFC4122
                && id.to_string() == value
        })
    })
}

const UNVERIFIED: &str =
    "Could not verify the Codex account switch. Check the selected provider and try again.";

pub(crate) fn codex_switch(
    active: &Record,
    target: &str,
    target_driver: Option<&str>,
    providers: &dyn Providers,
) -> Result<Option<AccountSwitch>, String> {
    let source = text(active, "providerInstanceId").filter(|s| !s.is_empty());
    if source == Some(target) || !(shadow(target) || source.is_some_and(shadow)) {
        return Ok(None);
    }
    let source = source.ok_or(UNVERIFIED)?;
    let driver = text(active, "driver").ok_or(UNVERIFIED)?;
    let target_driver = target_driver.ok_or(UNVERIFIED)?;
    // Reserved IDs are filtered from ordinary settings by the store. Verify
    // the live rows as well as the driver recorded on the conversation.
    if (shadow(source) && driver != "codex")
        || (shadow(target) && target_driver != "codex")
        || providers.driver(source).as_deref() != Ok(driver)
    {
        return Err(UNVERIFIED.into());
    }
    Ok(
        (driver == "codex" && target_driver == "codex").then(|| AccountSwitch {
            codex: true,
            source: source.into(),
            target: target.into(),
        }),
    )
}

pub(crate) fn google_switch(
    active: &Record,
    target: &str,
    target_driver: Option<&str>,
) -> Result<Option<AccountSwitch>, String> {
    let source = text(active, "providerInstanceId").filter(|id| !id.is_empty());
    let driver = text(active, "driver").filter(|driver| !driver.is_empty());
    if source == Some(target)
        || (driver != Some("antigravity") && target_driver != Some("antigravity"))
    {
        return Ok(None);
    }
    match (source, driver, target_driver) {
        (Some(source), Some("antigravity"), Some("antigravity")) => {
            Ok(Some(AccountSwitch { codex: false, source: source.to_owned(), target: target.to_owned() }))
        }
        (Some(_), Some(_), Some(_)) => Ok(None),
        _ => Err("Could not verify the Google account switch. Check the selected provider and try again.".into()),
    }
}

pub(crate) const ACCOUNT_CHANGED: &str =
    "The selected Google account changed. Check the account and try again.";

impl AccountSwitch {
    pub(crate) fn changed(&self) -> &'static str {
        if self.codex {
            UNVERIFIED
        } else {
            ACCOUNT_CHANGED
        }
    }

    pub(crate) fn still_selected(
        &self,
        tx: &Transaction<'_>,
        id: &str,
        providers: &Turns,
    ) -> rusqlite::Result<bool> {
        Ok(
            matches!(reading(tx, id, Some(providers), true)?, Some(Plan::Fresh(change)) if change == *self),
        )
    }
}

enum Plan {
    Fresh(AccountSwitch),
    Handoff(Box<Reading>),
    Refused(String),
}

fn reading(
    transaction: &Transaction<'_>,
    thread_id: &str,
    providers: Option<&Turns>,
    manual: bool,
) -> rusqlite::Result<Option<Plan>> {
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
    let Some(active) = super::boundary::conversation_provider_thread(
        transaction,
        thread_id,
        thread.text("activeProviderThreadId"),
    )?
    else {
        return Ok(None);
    };
    if let Some(providers) = providers
        && text(&active, "providerInstanceId") != Some(&instance)
    {
        let driver = providers.driver(&instance).ok();
        match codex_switch(&active, &instance, driver.as_deref(), providers).and_then(|change| {
            match change {
                None if manual => google_switch(&active, &instance, driver.as_deref()),
                some => Ok(some),
            }
        }) {
            Ok(Some(change)) => return Ok(Some(Plan::Fresh(change))),
            Err(reason) => return Ok(Some(Plan::Refused(reason))),
            Ok(None) => {}
        }
    }
    if !decide::switches(&instance, text(&active, "providerInstanceId")) {
        return Ok(None);
    }
    let switch = read(transaction, thread_id, &instance)?;
    if switch.covered.is_empty() {
        return Ok(None);
    }
    let ordinal = switch.next_ordinal();
    let items = items(transaction, thread_id, &switch.covered_ids())?;
    Ok(Some(Plan::Handoff(Box::new(Reading {
        switch,
        ordinal,
        instance,
        items,
    }))))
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
        self.plan_switch(thread_id, None, false)
            .await
            .map(|(_, handoff)| handoff)
    }

    /// Resolve the profile before fork, import or steering can carry earlier work.
    pub(crate) async fn prepare_message_switch(
        self: &Arc<Self>,
        thread_id: &str,
        message: &mut Message,
    ) -> Result<Option<AccountSwitch>, String> {
        if message.fresh_context {
            message.switch = self
                .prepare_switch(thread_id, message.fresh_context)
                .await?;
            return Ok(None);
        }
        let (change, handoff) = self
            .plan_switch(
                thread_id,
                Some(self.clone()),
                message.scheduled_task_id.is_none(),
            )
            .await?;
        if let Some(account) = &change {
            if message.restart_continuation_of.is_some()
                || message.manual_continuation_of.is_some()
                || message.usage_limit_continuation_of.is_some()
            {
                return Err(if account.codex {
                    "A turn cannot resume in a different Codex home. Send a new message."
                } else {
                    "A turn cannot resume on a different Google account. Send a new message."
                }
                .into());
            }
            message.fresh_context = true;
        }
        message.switch = handoff;
        Ok(change)
    }

    async fn plan_switch(
        &self,
        thread_id: &str,
        profiles: Option<Arc<Turns>>,
        manual: bool,
    ) -> Result<(Option<AccountSwitch>, Option<Prepared>), String> {
        let db = self.db.clone();
        let read_thread = thread_id.to_owned();
        let plan = tokio::task::spawn_blocking(move || {
            db.read(|tx| reading(tx, &read_thread, profiles.as_deref(), manual))
        })
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error: rusqlite::Error| error.to_string())?;
        let reading = match plan {
            None => return Ok((None, None)),
            Some(Plan::Fresh(change)) => return Ok((Some(change), None)),
            Some(Plan::Refused(reason)) => return Err(reason),
            Some(Plan::Handoff(reading)) => *reading,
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
        Ok((
            None,
            Some(Prepared {
                ordinal,
                covered: switch.covered_ids(),
                target,
                transfer_id: prepared.transfer_id,
                handoff: prepared.handoff,
            }),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shadow_names_require_a_canonical_server_uuid() {
        assert!(shadow("codex_shadow_00000000-0000-4000-8000-000000000001"));
        for id in [
            "codex_shadow_work",
            "codex_shadow_00000000-0000-4000-8000-00000000000A",
            "codex_shadow_00000000-0000-1000-8000-000000000001",
            "codex_shadow_00000000-0000-4000-0000-000000000001",
        ] {
            assert!(!shadow(id));
        }
    }

    #[test]
    fn missing_drivers_only_block_a_possible_google_switch() {
        let mut source = Record::new();
        source.insert("providerInstanceId".into(), json!("first"));
        assert!(google_switch(&source, "other", Some("antigravity")).is_err());
        assert!(matches!(google_switch(&source, "other", None), Ok(None)));
        source.insert("driver".into(), json!("antigravity"));
        assert!(google_switch(&source, "other", None).is_err());
        assert!(matches!(google_switch(&source, "first", None), Ok(None)));
        assert!(matches!(
            google_switch(&source, "other", Some("codex")),
            Ok(None)
        ));
        source.insert("driver".into(), json!("codex"));
        assert!(matches!(
            google_switch(&source, "other", Some("antigravity")),
            Ok(None)
        ));
    }
}
