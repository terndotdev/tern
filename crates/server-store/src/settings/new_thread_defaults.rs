//! Validates new-thread defaults for a server or project.

use serde_json::{Map, Value};
use tern_server_wire::schema::js_trim;

const MODELS: [&str; 2] = ["defaultModelSelection", "fallbackModelSelection"];

/// The server-wide switch that holds threads agents launch to the defaults above, even when
/// the agent names a model of its own. Projects have no override of it.
pub const ENFORCE_FOR_AGENTS: &str = "enforceNewThreadDefaultsForAgents";

/// The new value of [`ENFORCE_FOR_AGENTS`] in `patch`, if it sets one.
pub fn enforcement(patch: &Map<String, Value>) -> Result<Option<bool>, &'static str> {
    match patch.get(ENFORCE_FOR_AGENTS) {
        None => Ok(None),
        Some(Value::Bool(enforce)) => Ok(Some(*enforce)),
        Some(_) => Err("enforceNewThreadDefaultsForAgents must be a boolean"),
    }
}

pub fn changes(patch: &Map<String, Value>) -> Result<Vec<(&'static str, Value)>, &'static str> {
    let mut changes = Vec::new();
    for key in MODELS {
        if let Some(value) = patch.get(key) {
            changes.push((key, selection(value)?));
        }
    }
    if let Some(value) = patch.get("defaultRuntimeMode") {
        if !value.is_null()
            && !matches!(
                value.as_str(),
                Some("approval-required" | "auto-accept-edits" | "auto" | "full-access")
            )
        {
            return Err("defaultRuntimeMode must name a supported permission mode or be null");
        }
        changes.push(("defaultRuntimeMode", value.clone()));
    }
    if let Some(value) = patch.get("defaultThreadEnvMode") {
        match value {
            Value::Null => changes.push(("defaultThreadEnvMode", Value::Null)),
            Value::String(mode) if matches!(mode.as_str(), "local" | "worktree") => {
                changes.push(("defaultThreadEnvMode", value.clone()));
            }
            _ => return Err("defaultThreadEnvMode must be local, worktree, or null"),
        }
    }
    Ok(changes)
}

/// `value` as a model selection with its names trimmed, or null as it is.
pub(super) fn selection(value: &Value) -> Result<Value, &'static str> {
    if value.is_null() {
        return Ok(Value::Null);
    }
    let name = |value: &Value| {
        value
            .as_str()
            .map(js_trim)
            .filter(|text| !text.is_empty())
            .map(str::to_owned)
    };
    let instance = value
        .get("instanceId")
        .or_else(|| value.get("provider"))
        .and_then(name)
        .ok_or("A model selection must name a provider instance")?;
    let model = value
        .get("model")
        .and_then(name)
        .ok_or("A model selection must name a model")?;
    let mut selection = serde_json::json!({ "instanceId": instance, "model": model });
    if let Some(options) = value.get("options").filter(|options| !options.is_null()) {
        let valid_value = |value: &Value| value.is_boolean() || name(value).is_some();
        let valid = match options {
            Value::Object(options) => options.values().all(valid_value),
            Value::Array(options) => options.iter().all(|option| {
                option.get("id").and_then(name).is_some()
                    && option.get("value").is_some_and(valid_value)
            }),
            _ => false,
        };
        if !valid {
            return Err("Model options must name choices or on/off flags");
        }
        selection["options"] = options.clone();
    }
    Ok(selection)
}
