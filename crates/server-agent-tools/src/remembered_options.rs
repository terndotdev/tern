//! The options a thread an agent starts takes when the agent names none: the ones the user last
//! chose for the model, which the app keeps in the `modelOptionsByModel` setting.

use serde_json::{Value, json};
use tern_server_threads::turns::selection::SESSION_MODE_OPTIONS;

use super::delegation::advertised;
use super::text;

/// Gives `selection` the user's options for its model when it has no `options`. An empty list is
/// a choice of the model's defaults and stays.
///
/// Only what the model offers now is taken, as the app's picker does. An option that sets the
/// agent's own mode is left out: tern cannot hold it to the thread's runtime mode, so a caller
/// has to ask for it, which `check_model` and `refuse_agent_mode_pick` check.
pub(super) fn fill(selection: &mut Value, settings: &Value, provider: Option<&Value>) {
    if selection
        .get("options")
        .is_some_and(|options| !options.is_null())
    {
        return;
    }
    // The selection may name the model by an alias; the app saves it by its slug.
    let Some(model) = provider.and_then(|provider| advertised(provider, text(selection, "model")))
    else {
        return;
    };
    let saved =
        &settings["modelOptionsByModel"][text(selection, "instanceId")][text(model, "slug")];
    let options: Vec<Value> = saved
        .as_array()
        .into_iter()
        .flatten()
        .filter(|option| offers(model, option))
        .map(|option| json!({"id": option["id"], "value": option["value"]}))
        .collect();
    if !options.is_empty() {
        selection["options"] = Value::Array(options);
    }
}

fn offers(model: &Value, option: &Value) -> bool {
    let id = text(option, "id");
    if SESSION_MODE_OPTIONS.contains(&id) {
        return false;
    }
    let Some(descriptor) = model["capabilities"]["optionDescriptors"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|descriptor| descriptor["id"] == id)
    else {
        return false;
    };
    let lists = |key: &str, matches: &dyn Fn(&Value) -> bool| {
        descriptor[key]
            .as_array()
            .is_some_and(|values| values.iter().any(matches))
    };
    let value = &option["value"];
    descriptor["role"] != "mode"
        && match text(descriptor, "type") {
            "boolean" => value.is_boolean(),
            "select" => {
                lists("options", &|choice| choice["id"] == *value)
                    && !lists("promptInjectedValues", &|injected| injected == value)
            }
            _ => false,
        }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn provider() -> Value {
        json!({"instanceId": "claude", "models": [{
            "slug": "claude-opus", "aliases": ["opus"],
            "capabilities": {"optionDescriptors": [
                {"id": "effort", "type": "select",
                 "options": [{"id": "low"}, {"id": "medium"}, {"id": "ultrathink"}],
                 "promptInjectedValues": ["ultrathink"]},
                {"id": "fastMode", "type": "boolean"},
                {"id": "agent-mode", "type": "select", "role": "mode", "options": [{"id": "yolo"}]},
            ]},
        }]})
    }

    fn filled(selection: Value, saved: Value) -> Value {
        let settings = json!({"modelOptionsByModel": {"claude": {"claude-opus": saved}}});
        let mut selection = selection;
        fill(&mut selection, &settings, Some(&provider()));
        selection["options"].clone()
    }

    #[test]
    fn saved_options_apply_only_when_none_are_named() {
        let saved = json!([{"id": "effort", "value": "medium"}, {"id": "fastMode", "value": true}]);
        for model in ["claude-opus", "Opus"] {
            let selection = json!({"instanceId": "claude", "model": model});
            assert_eq!(filled(selection, saved.clone()), saved);
        }
        for named in [json!([{"id": "effort", "value": "low"}]), json!([])] {
            let selection = json!({
                "instanceId": "claude", "model": "claude-opus", "options": named,
            });
            assert_eq!(filled(selection, saved.clone()), named);
        }
        // Another instance's model of the same name has its own options.
        let other = json!({"instanceId": "claude-work", "model": "claude-opus"});
        assert_eq!(filled(other, saved), Value::Null);
    }

    #[test]
    fn saved_options_the_model_does_not_take_are_left_out() {
        let selection = || json!({"instanceId": "claude", "model": "claude-opus"});
        let stale = [
            json!({"id": "effort", "value": "max"}),
            json!({"id": "effort", "value": "ultrathink"}),
            json!({"id": "fastMode", "value": "on"}),
            json!({"id": "thinking", "value": true}),
            json!({"id": "agent-mode", "value": "yolo"}),
            json!({"id": "_tern/session-mode", "value": "unrestricted"}),
            json!("junk"),
        ];
        assert_eq!(filled(selection(), json!(stale)), Value::Null);
        let mut mixed = stale.to_vec();
        mixed.push(json!({"id": "fastMode", "value": false}));
        assert_eq!(
            filled(selection(), json!(mixed)),
            json!([{"id": "fastMode", "value": false}])
        );
        assert_eq!(filled(selection(), json!("junk")), Value::Null);
    }
}
