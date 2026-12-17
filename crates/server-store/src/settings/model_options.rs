//! tern's own `modelOptionsByModel`: the options the user last chose for each model, by provider
//! instance and then by model slug. The app keeps it current with `setModelOptions`, and a thread
//! an agent starts without options takes them from it (`tern-server-agent-tools`).

use serde_json::{Map, Value, json};

use super::new_thread_defaults::selection;

pub(super) const SETTING: &str = "modelOptionsByModel";

/// The setting after `changes`, a list of model selections. Each replaces its model's options
/// whole, and one without options forgets them.
pub(super) fn apply(current: &Value, changes: &Value) -> Result<Value, &'static str> {
    let changes = changes
        .as_array()
        .ok_or("setModelOptions must be a list of model selections")?;
    let mut saved = current.as_object().cloned().unwrap_or_default();
    for change in changes {
        let change = selection(change)?;
        let (Some(instance), Some(model)) =
            (change["instanceId"].as_str(), change["model"].as_str())
        else {
            return Err("setModelOptions must name a provider instance and a model");
        };
        let options = match change.get("options") {
            None => Vec::new(),
            Some(Value::Array(options)) => options
                .iter()
                .map(|option| json!({ "id": option["id"], "value": option["value"] }))
                .collect(),
            Some(_) => return Err("setModelOptions must list options as { id, value }"),
        };
        let mut models: Map<String, Value> = saved
            .get(instance)
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        if options.is_empty() {
            models.shift_remove(model);
        } else {
            models.insert(model.to_owned(), Value::Array(options));
        }
        if models.is_empty() {
            saved.shift_remove(instance);
        } else {
            saved.insert(instance.to_owned(), Value::Object(models));
        }
    }
    Ok(Value::Object(saved))
}
