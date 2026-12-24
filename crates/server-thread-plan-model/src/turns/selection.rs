//! What a model selection change does to the thread's provider sessions
//! (`ProviderSwitchService.plan` and `decideProviderSessionTransition`), from the sessions
//! `tern-server-threads`' `turns::selection` reads (`Context`): a change to another instance
//! hands the conversation over (`to_another_instance`), and one on the thread's own instance is
//! decided at once or asked of its adapter (`on_its_instance`, `classified`). The plan then names
//! the sessions the change releases.

use serde_json::Value;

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

/// Option ids that set an agent's own session mode whatever the descriptors say: today's, and the
/// one it had before, which the agent's adapter still takes.
pub const SESSION_MODE_OPTIONS: [&str; 2] = ["_tern/session-mode", "_t3/session-mode"];

/// A session bound to the thread, as the plan reads it.
#[derive(Debug, Clone, PartialEq)]
pub struct Bound {
    pub id: String,
    pub instance_id: String,
    pub live: bool,
    pub capabilities: Value,
}

/// Whether a session with this stored status still runs.
pub fn is_live(status: &str) -> bool {
    status != "stopped" && status != "error"
}

/// What the plan reads of the thread.
#[derive(Debug, Clone, PartialEq)]
pub struct Context {
    pub current: Value,
    /// The sessions bound to it, newest first.
    pub sessions: Vec<Bound>,
    /// Whether its active provider thread, on its instance, has a native conversation.
    pub native_provider_thread: bool,
}

/// What a change on the thread's own instance does.
#[derive(Debug, Clone, PartialEq)]
pub enum Change<'a> {
    Decided(Transition),
    /// The instance's adapter classifies it (`planSelectionTransition`), from these capabilities
    /// of its session.
    Asked(&'a Value),
}

impl Context {
    /// Whether `target` is on another provider instance than the thread.
    pub fn changes_instance(&self, target: &Value) -> bool {
        self.current["instanceId"] != target["instanceId"]
    }

    /// The plan for a change to another provider instance: each instance continues its own native
    /// conversations, so the conversation is handed over. `runs` says whether a turn may run on
    /// it, asked only of a `registered` one.
    pub fn to_another_instance(
        &self,
        instance: &str,
        registered: bool,
        runs: impl FnOnce() -> bool,
    ) -> Plan {
        let transition = if !registered {
            Transition::Reject(String::new())
        } else if runs() {
            Transition::CreateWithHandoff
        } else {
            Transition::Reject("The target provider instance is unavailable.".to_owned())
        };
        Plan {
            release: self.released(&transition, instance),
            transition,
            has_current: true,
            instance_changed: true,
            missing_adapter: (!registered).then(|| instance.to_owned()),
            applies_in_session: Vec::new(),
        }
    }

    /// The thread's sessions on `instance`, newest first.
    fn on<'a>(&'a self, instance: &str) -> impl Iterator<Item = &'a Bound> {
        self.sessions
            .iter()
            .filter(move |session| session.instance_id == instance)
    }

    /// Its live session on `instance`.
    fn current_session(&self, instance: &str) -> Option<&Bound> {
        self.on(instance).find(|session| session.live)
    }

    fn has_current(&self, instance: &str) -> bool {
        self.current_session(instance).is_some() || self.native_provider_thread
    }

    /// What a change to `target`, on the thread's own instance, does.
    pub fn on_its_instance(&self, target: &Value) -> Change<'_> {
        let instance = instance_of(target);
        if !self.has_current(instance) {
            return Change::Decided(Transition::CreateWithHandoff);
        }
        if selections_equal(&self.current, target) {
            return Change::Decided(Transition::Reuse);
        }
        let latest = self
            .current_session(instance)
            .or_else(|| self.on(instance).next());
        match latest {
            // No session record left to switch in place; the next session starts with it.
            None => Change::Decided(Transition::SwitchModelInSession),
            Some(session) => Change::Asked(&session.capabilities),
        }
    }

    /// The plan for a change to `target`, on the thread's own instance, that makes `transition`.
    /// `applies_in_session` are the live sessions that can apply a selection to a running turn.
    pub fn plan(
        &self,
        target: &Value,
        transition: Transition,
        applies_in_session: Vec<String>,
    ) -> Plan {
        let instance = instance_of(target);
        Plan {
            release: self.released(&transition, instance),
            transition,
            has_current: self.has_current(instance),
            instance_changed: false,
            missing_adapter: None,
            applies_in_session,
        }
    }

    /// The live sessions `transition` to `instance` releases: the one it restarts, or those of
    /// other instances when the conversation is handed over.
    fn released(&self, transition: &Transition, instance: &str) -> Vec<String> {
        let current = self.current_session(instance);
        self.sessions
            .iter()
            .filter(|session| session.live)
            .filter(|session| match transition {
                Transition::RestartAndResume => {
                    current.is_some_and(|current| current.id == session.id)
                }
                Transition::CreateWithHandoff => session.instance_id != instance,
                _ => false,
            })
            .map(|session| session.id.clone())
            .collect()
    }
}

/// The provider instance a selection names.
pub fn instance_of(selection: &Value) -> &str {
    selection["instanceId"].as_str().unwrap_or_default()
}

/// The transition an adapter's `planSelectionTransition` answer names.
pub fn classified(answer: &Value) -> Transition {
    match answer["type"].as_str() {
        Some("apply_on_next_turn") => Transition::SwitchModelInSession,
        Some("restart_session") => Transition::RestartAndResume,
        Some("create_with_handoff") => Transition::CreateWithHandoff,
        Some("reject") => {
            Transition::Reject(answer["reason"].as_str().unwrap_or_default().to_owned())
        }
        _ => Transition::Reject(
            "The provider adapter did not classify the selection change.".to_owned(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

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
