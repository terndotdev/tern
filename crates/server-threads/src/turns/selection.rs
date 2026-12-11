//! What a model selection change does to the thread's provider sessions, ported from
//! `ProviderSwitchService.plan` and `decideProviderSessionTransition` for a change on the thread's
//! own provider instance. The adapter classifies the change (`planSelectionTransition`, through
//! the instance's adapter) when the thread has a live session or a native provider thread; the plan then
//! names the sessions the change releases.

use serde_json::{Value, json};

use super::Turns;
use crate::threads::thread;

/// `ProviderSessionTransition`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Transition {
    Reuse,
    SwitchModelInSession,
    RestartAndResume,
    CreateWithHandoff,
    Reject(String),
}

/// The transition and the live sessions it releases.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub transition: Transition,
    /// Whether the thread had a session or a native provider thread on its instance.
    pub has_current: bool,
    /// Whether the change moves the thread to another provider instance.
    pub instance_changed: bool,
    /// The target instance, when no adapter is registered for it.
    pub missing_adapter: Option<String>,
    pub release: Vec<String>,
    /// The live sessions that can apply a selection to a running turn
    /// (`applyModelSelection`).
    pub applies_in_session: Vec<String>,
}

/// `canonicalModelSelectionOptions`: each option as its id and its value's text.
fn options(selection: &Value) -> Vec<(String, String)> {
    let mut options: Vec<(String, String)> = selection["options"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|option| {
            let value = match &option["value"] {
                Value::String(text) => text.clone(),
                other => other.to_string(),
            };
            (option["id"].as_str().unwrap_or_default().to_owned(), value)
        })
        .collect();
    options.sort();
    options
}

/// `modelSelectionsEqual`.
pub fn selections_equal(left: &Value, right: &Value) -> bool {
    left["instanceId"] == right["instanceId"]
        && left["model"] == right["model"]
        && options(left) == options(right)
}

/// A session bound to the thread, as the plan reads it.
struct Bound {
    id: String,
    instance_id: String,
    live: bool,
    capabilities: Value,
}

/// What the plan reads of the thread.
struct Context {
    current: Value,
    sessions: Vec<Bound>,
    native_provider_thread: bool,
}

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
                live: status != "stopped" && status != "error",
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
        let instance = target["instanceId"].as_str().unwrap_or_default();
        if context.current["instanceId"] != target["instanceId"] {
            use super::intake::Providers;
            // `providerAdapters.get`.
            if !self.adapters_attached() {
                return Err(super::NOT_ATTACHED.to_owned());
            }
            // Upstream's adapter registry holds an adapter for every instance the settings list
            // and each built-in one they need not list; any other is not registered.
            let settings = self.settings.current();
            let registered = settings["providerInstances"].get(instance).is_some()
                || super::DEFAULT_INSTANCE_DRIVERS.contains(&instance);
            if !registered {
                return Ok(Some(Plan {
                    transition: Transition::Reject(String::new()),
                    has_current: true,
                    instance_changed: true,
                    missing_adapter: Some(instance.to_owned()),
                    release: Vec::new(),
                    applies_in_session: Vec::new(),
                }));
            }
            let transition = match self.driver(instance) {
                Ok(_) => Transition::CreateWithHandoff,
                Err(_) => {
                    Transition::Reject("The target provider instance is unavailable.".to_owned())
                }
            };
            let release = match transition {
                Transition::CreateWithHandoff => context
                    .sessions
                    .iter()
                    .filter(|session| session.live && session.instance_id != instance)
                    .map(|session| session.id.clone())
                    .collect(),
                _ => Vec::new(),
            };
            return Ok(Some(Plan {
                transition,
                has_current: true,
                instance_changed: true,
                missing_adapter: None,
                release,
                applies_in_session: Vec::new(),
            }));
        }
        let on_instance: Vec<&Bound> = context
            .sessions
            .iter()
            .filter(|session| session.instance_id == instance)
            .collect();
        let current_session = on_instance.iter().find(|session| session.live);
        let has_current = current_session.is_some() || context.native_provider_thread;
        let changed = !selections_equal(&context.current, target);
        let transition = if !has_current {
            Transition::CreateWithHandoff
        } else if !changed {
            Transition::Reuse
        } else {
            let negotiated = current_session
                .map(|session| &session.capabilities)
                .or_else(|| on_instance.first().map(|session| &session.capabilities));
            let classified = match negotiated {
                // No session record left to switch in place; the next session starts with it.
                None => json!({ "type": "apply_on_next_turn" }),
                Some(capabilities) => {
                    if !self.adapters_attached() {
                        return Err(super::NOT_ATTACHED.to_owned());
                    }
                    self.plan_selection_transition(
                        instance,
                        json!({
                            "current": context.current,
                            "target": target,
                            "sessionCapabilities": capabilities,
                        }),
                    )
                    .await
                    .map_err(|error| error.to_string())?
                }
            };
            match classified["type"].as_str() {
                Some("apply_on_next_turn") => Transition::SwitchModelInSession,
                Some("restart_session") => Transition::RestartAndResume,
                Some("create_with_handoff") => Transition::CreateWithHandoff,
                Some("reject") => {
                    Transition::Reject(classified["reason"].as_str().unwrap_or_default().to_owned())
                }
                _ => Transition::Reject(
                    "The provider adapter did not classify the selection change.".to_owned(),
                ),
            }
        };
        let release = context
            .sessions
            .iter()
            .filter(|session| session.live)
            .filter(|session| match &transition {
                Transition::RestartAndResume => {
                    current_session.is_some_and(|current| current.id == session.id)
                }
                Transition::CreateWithHandoff => session.instance_id != instance,
                _ => false,
            })
            .map(|session| session.id.clone())
            .collect();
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
        Ok(Some(Plan {
            transition,
            has_current,
            instance_changed: false,
            missing_adapter: None,
            release,
            applies_in_session,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selections_with_the_same_options_in_another_order_are_equal() {
        let left = json!({ "instanceId": "a", "model": "m", "options": [
            { "id": "effort", "value": "high" }, { "id": "fast", "value": true } ] });
        let right = json!({ "instanceId": "a", "model": "m", "options": [
            { "id": "fast", "value": true }, { "id": "effort", "value": "high" } ] });
        assert!(selections_equal(&left, &right));
        let other = json!({ "instanceId": "a", "model": "m", "options": [
            { "id": "fast", "value": true } ] });
        assert!(!selections_equal(&left, &other));
        assert!(!selections_equal(
            &json!({ "instanceId": "a", "model": "m" }),
            &json!({ "instanceId": "a", "model": "n" })
        ));
    }
}
