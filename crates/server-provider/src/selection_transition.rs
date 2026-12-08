//! What a model selection change does to a live provider session, ported from
//! `packages/provider-core/src/server/selectionTransition.ts`, with `modelSelectionsEqual` from
//! `packages/shared/src/model.ts`.
//!
//! The input is the JSON an adapter's `planSelectionTransition` gets,
//! `{current, target, sessionCapabilities}`; the plan is the JSON it answers,
//! `{type: "apply_on_next_turn" | "restart_session" | "create_with_handoff" | "reject", reason?}`.

use std::cmp::Ordering;

use serde_json::{Value, json};

/// `turnScopedSelectionTransition`: providers that take the model with each turn apply any
/// change on the next one.
pub fn turn_scoped_selection_transition() -> Value {
    json!({ "type": "apply_on_next_turn" })
}

/// `acpSelectionTransition`: an ACP session switches models only when it says it can.
pub fn acp_selection_transition(input: &Value) -> Value {
    let model_changed = input["current"]["model"] != input["target"]["model"];
    let can_switch = input["sessionCapabilities"]["sessions"]["supportsModelSwitchInSession"]
        .as_bool()
        .unwrap_or(false);
    if model_changed && !can_switch {
        return json!({
            "type": "reject",
            "reason": "The active ACP session does not expose a model-switch capability.",
        });
    }
    turn_scoped_selection_transition()
}

/// `String(value)` for an option's value, which is a string or a boolean.
fn option_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

/// `canonicalModelSelectionOptions`: the options as `[id, value]`, sorted by id and then by the
/// value's text.
///
/// Upstream compares with `localeCompare`; this compares code points. Sorting only lines both
/// sides up for [`model_selections_equal`], and two lists sort alike under either order unless
/// they hold distinct strings `localeCompare` ranks equal.
fn canonical_options(selection: &Value) -> Vec<(&str, &Value)> {
    let mut options: Vec<(&str, &Value)> = selection["options"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|option| (option["id"].as_str().unwrap_or_default(), &option["value"]))
        .collect();
    options.sort_by(|left, right| match left.0.cmp(right.0) {
        Ordering::Equal => option_text(left.1).cmp(&option_text(right.1)),
        order => order,
    });
    options
}

/// `modelSelectionsEqual`: the same instance, model and options, in any order. A `"true"` and a
/// `true` differ, as `===` tells them apart.
pub fn model_selections_equal(left: &Value, right: &Value) -> bool {
    if left["instanceId"] != right["instanceId"] || left["model"] != right["model"] {
        return false;
    }
    canonical_options(left) == canonical_options(right)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(current: &str, target: &str, switch: bool) -> Value {
        json!({
            "current": { "instanceId": "acp", "model": current },
            "target": { "instanceId": "acp", "model": target },
            "sessionCapabilities": { "sessions": { "supportsModelSwitchInSession": switch } },
        })
    }

    #[test]
    fn rejects_a_model_change_the_session_cannot_switch_to() {
        assert_eq!(
            acp_selection_transition(&input("a", "b", false)).to_string(),
            r#"{"type":"reject","reason":"The active ACP session does not expose a model-switch capability."}"#
        );
        assert_eq!(
            acp_selection_transition(&input("a", "b", true)),
            json!({ "type": "apply_on_next_turn" })
        );
        assert_eq!(
            acp_selection_transition(&input("a", "a", false)),
            json!({ "type": "apply_on_next_turn" })
        );
    }

    #[test]
    fn compares_selections_without_regard_to_option_order() {
        let left = json!({
            "instanceId": "codex",
            "model": "gpt",
            "options": [{ "id": "effort", "value": "high" }, { "id": "fastMode", "value": true }],
        });
        let right = json!({
            "instanceId": "codex",
            "model": "gpt",
            "options": [{ "id": "fastMode", "value": true }, { "id": "effort", "value": "high" }],
        });
        assert!(model_selections_equal(&left, &right));
        let text = json!({
            "instanceId": "codex",
            "model": "gpt",
            "options": [{ "id": "fastMode", "value": "true" }, { "id": "effort", "value": "high" }],
        });
        assert!(!model_selections_equal(&left, &text));
        let other = json!({ "instanceId": "codex", "model": "gpt" });
        assert!(!model_selections_equal(&left, &other));
        assert!(model_selections_equal(
            &other,
            &json!({ "instanceId": "codex", "model": "gpt", "options": [] })
        ));
    }
}
