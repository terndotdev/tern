//! What a model selection change does to the thread's provider sessions, as
//! `tern-server-threads`' `turns::selection` plans it (`ProviderSwitchService.plan`).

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
