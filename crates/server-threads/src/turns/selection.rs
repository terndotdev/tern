//! Plans what a model selection change does to the thread's provider sessions, ported from
//! `ProviderSwitchService.plan`: reads them, has the instance's adapter classify the change
//! (`planSelectionTransition`) when the plan asks for it, and names the sessions that can apply
//! a selection to a running turn. What the change does is `tern-server-threads-model`'s
//! `turns::selection`.

use serde_json::{Value, json};
use tern_server_threads_model::turns::routing::registered;
use tern_server_threads_model::turns::selection::{
    Bound, Change, Context, classified, instance_of, is_live,
};

use super::Turns;
use crate::threads::thread;

pub use tern_server_threads_model::turns::selection::{
    Plan, SESSION_MODE_OPTIONS, Transition, selections_equal,
};

fn read(
    transaction: &rusqlite::Transaction<'_>,
    thread_id: &str,
) -> rusqlite::Result<Option<Context>> {
    let Some(Ok(thread)) = thread::read(transaction, thread_id)? else {
        return Ok(None);
    };
    let current = thread.get("modelSelection").cloned().unwrap_or(Value::Null);
    // Newest first, as the plan sorts them.
    let sessions = transaction
        .prepare_cached(
            "SELECT session.provider_session_id, session.provider_instance_id, session.status, \
             json_extract(session.payload_json, '$.capabilities') \
             FROM orchestration_v2_projection_provider_sessions AS session \
             JOIN orchestration_v2_projection_provider_session_bindings AS binding \
               ON binding.provider_session_id = session.provider_session_id \
             WHERE binding.thread_id = ?1 \
             ORDER BY session.updated_at DESC, session.provider_session_id ASC",
        )?
        .query_map([thread_id], |row| {
            let status: String = row.get(2)?;
            let capabilities: Option<String> = row.get(3)?;
            Ok(Bound {
                id: row.get(0)?,
                instance_id: row.get(1)?,
                live: is_live(&status),
                capabilities: capabilities
                    .and_then(|text| serde_json::from_str(&text).ok())
                    .unwrap_or(Value::Null),
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let native_provider_thread = match thread.text("activeProviderThreadId") {
        None => false,
        Some(id) => transaction
            .prepare_cached(
                "SELECT 1 FROM orchestration_v2_projection_provider_threads \
                 WHERE provider_thread_id = ?1 AND provider_instance_id = ?2 \
                   AND json_type(payload_json, '$.nativeThreadRef') = 'object'",
            )?
            .exists(rusqlite::params![id, current["instanceId"].as_str()])?,
    };
    Ok(Some(Context {
        current,
        sessions,
        native_provider_thread,
    }))
}

impl Turns {
    /// `ProviderSwitchService.plan` for a change to `target`. `None` when the thread is missing,
    /// which the decision refuses. A change to another instance hands the conversation over:
    /// each instance continues its own native conversations.
    pub async fn plan_selection(
        &self,
        thread_id: &str,
        target: &Value,
    ) -> Result<Option<Plan>, String> {
        let db = self.db.clone();
        let thread = thread_id.to_owned();
        let context = tokio::task::spawn_blocking(move || db.read(|tx| read(tx, &thread)))
            .await
            .map_err(|error| error.to_string())?
            .map_err(|error: rusqlite::Error| error.to_string())?;
        let Some(context) = context else {
            return Ok(None);
        };
        let instance = instance_of(target);
        if context.changes_instance(target) {
            use super::intake::Providers;
            if !self.adapters_attached() {
                return Err(super::NOT_ATTACHED.to_owned());
            }
            let registered = registered(&self.settings.current(), instance);
            return Ok(Some(context.to_another_instance(
                instance,
                registered,
                || self.driver(instance).is_ok(),
            )));
        }
        let transition = match context.on_its_instance(target) {
            Change::Decided(transition) => transition,
            Change::Asked(capabilities) => {
                if !self.adapters_attached() {
                    return Err(super::NOT_ATTACHED.to_owned());
                }
                let answer = self
                    .plan_selection_transition(
                        instance,
                        json!({
                            "current": context.current,
                            "target": target,
                            "sessionCapabilities": capabilities,
                        }),
                    )
                    .await
                    .map_err(|error| error.to_string())?;
                classified(&answer)
            }
        };
        let applies_in_session = self
            .sessions
            .lock()
            .await
            .values()
            .filter(|session| {
                session.has_operation(tern_server_provider::Operation::ApplyModelSelection)
            })
            .map(|session| session.id.clone())
            .collect();
        Ok(Some(context.plan(target, transition, applies_in_session)))
    }
}
