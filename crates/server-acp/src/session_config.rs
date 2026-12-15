//! The options an ACP agent offers for its session, as tern's provider option descriptors, ported
//! from `packages/provider-acp/src/server/sessionConfig.ts`.
//!
//! Config options arrive as the agent sent them (`SessionConfigOption` in effect-acp's compat
//! schema: `{ id, name, description?, category?, type, currentValue, options? }`), so they are
//! read as JSON. Text is bounded in UTF-16 code units, as JavaScript counts it.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tern_server_wire::schema::{js_trim, utf16_len};

/// The id of the descriptor made from the agent's session modes.
pub const ACP_SESSION_MODE_OPTION_ID: &str = "_tern/session-mode";

/// Encodes a valid empty ACP choice as a non-empty tern id; map it back before applying it.
pub const ACP_EMPTY_OPTION_VALUE: &str = "_tern/empty";

/// Today's form of an option id or value, which a selection saved before tern named them has as
/// `_t3/...`.
pub(crate) fn current_option(text: &str) -> &str {
    match text {
        "_t3/session-mode" => ACP_SESSION_MODE_OPTION_ID,
        "_t3/empty" => ACP_EMPTY_OPTION_VALUE,
        text => text,
    }
}

const MAX_OPTION_DESCRIPTORS: usize = 16;
const MAX_OPTION_CHOICES: usize = 64;
const MAX_TEXT_LENGTH: usize = 256;
const MAX_DESCRIPTION_LENGTH: usize = 1_024;

/// `ProviderOptionChoice`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderOptionChoice {
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// What a descriptor's control stands for, when it is a known one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProviderOptionRole {
    /// An agent's own reasoning control, such as an ACP `thought_level`.
    Reasoning,
    /// The agent's own session mode, which can skip approvals.
    Mode,
}

/// `ProviderOptionDescriptor`, in its schema's key order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderOptionDescriptor {
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(flatten)]
    pub control: ProviderOptionControl,
}

/// A descriptor's `type` and the fields that go with it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum ProviderOptionControl {
    Select {
        options: Vec<ProviderOptionChoice>,
        #[serde(
            rename = "currentValue",
            default,
            skip_serializing_if = "Option::is_none"
        )]
        current_value: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        role: Option<ProviderOptionRole>,
    },
    Boolean {
        #[serde(
            rename = "currentValue",
            default,
            skip_serializing_if = "Option::is_none"
        )]
        current_value: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        role: Option<ProviderOptionRole>,
    },
}

/// One of the agent's session modes (`AcpSessionMode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionModeRef<'a> {
    pub id: &'a str,
    pub name: &'a str,
    pub description: Option<&'a str>,
}

/// The agent's session modes and the current one (`AcpSessionModeState`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionModeStateRef<'a> {
    pub current_mode_id: &'a str,
    pub available_modes: Vec<SessionModeRef<'a>>,
}

/// The first `max` UTF-16 code units of `value`. A surrogate pair the cut would split is left
/// out, where JavaScript would keep its first half.
fn js_prefix(value: &str, max: usize) -> &str {
    let mut units = 0;
    for (at, c) in value.char_indices() {
        units += c.len_utf16();
        if units > max {
            return &value[..at];
        }
    }
    value
}

/// `boundedText`: trimmed, then cut to `max`.
pub(crate) fn bounded_text(value: Option<&str>, max: usize) -> String {
    js_prefix(js_trim(value.unwrap_or_default()), max).to_owned()
}

/// `boundedOpaqueValue`: a value the wire carries unchanged, or nothing.
pub(crate) fn bounded_opaque_value(value: &str, max: usize) -> Option<&str> {
    (!value.is_empty() && value == js_trim(value) && utf16_len(value) <= max).then_some(value)
}

/// `choiceId`; `None` stands for a value that is not a string.
fn choice_id(value: Option<&str>) -> Option<String> {
    match value? {
        "" => Some(ACP_EMPTY_OPTION_VALUE.to_owned()),
        value => bounded_opaque_value(value, MAX_TEXT_LENGTH).map(str::to_owned),
    }
}

fn str_field<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key)?.as_str()
}

/// `isAcpThoughtLevelOption`. Mistral Vibe 3.1 sends its reasoning level under `thinking`, a
/// category ACP reserves but never defined.
pub fn is_acp_thought_level_option(option: &Value) -> bool {
    let category = str_field(option, "category");
    category == Some("thought_level")
        || (category == Some("thinking") && str_field(option, "type") == Some("select"))
}

/// `flattenSelectChoices`: a select option's choices, out of their groups.
pub fn flatten_select_choices(options: &Value) -> Vec<&Value> {
    let Some(candidates) = options.as_array() else {
        return Vec::new();
    };
    candidates
        .iter()
        .flat_map(|candidate| {
            if candidate.get("value").is_some() {
                vec![candidate]
            } else {
                candidate
                    .get("options")
                    .and_then(Value::as_array)
                    .map(|group| group.iter().collect())
                    .unwrap_or_default()
            }
        })
        .collect()
}

/// A choice as `selectChoices` reads it.
struct Candidate<'a> {
    value: Option<&'a str>,
    name: Option<&'a str>,
    description: Option<&'a str>,
}

/// `selectChoices`: distinct, bounded choices, at most 64.
fn select_choices<'a>(
    candidates: impl IntoIterator<Item = Candidate<'a>>,
) -> Vec<ProviderOptionChoice> {
    let mut seen = HashSet::new();
    let mut choices = Vec::new();
    for candidate in candidates {
        let Some(id) = choice_id(candidate.value) else {
            continue;
        };
        if !seen.insert(id.clone()) {
            continue;
        }
        let description = bounded_text(candidate.description, MAX_DESCRIPTION_LENGTH);
        let label = bounded_text(candidate.name, MAX_TEXT_LENGTH);
        choices.push(ProviderOptionChoice {
            label: if label.is_empty() { id.clone() } else { label },
            id,
            description: (!description.is_empty()).then_some(description),
        });
        if choices.len() == MAX_OPTION_CHOICES {
            break;
        }
    }
    choices
}

/// The current value when it is one of the choices.
fn current_choice(current: Option<String>, choices: &[ProviderOptionChoice]) -> Option<String> {
    current.filter(|current| choices.iter().any(|choice| &choice.id == current))
}

/// `acpProviderOptionDescriptors`: the agent's config options as descriptors, at most 16, and
/// its session modes as one more when no config option is its mode already.
pub fn acp_provider_option_descriptors(
    config_options: Option<&[Value]>,
    mode_state: Option<&SessionModeStateRef<'_>>,
) -> Vec<ProviderOptionDescriptor> {
    let mut descriptors = Vec::new();
    let mut seen = HashSet::new();
    let mut mirrored_mode_choice_sets: Vec<HashSet<String>> = Vec::new();
    let mut has_mode_category = false;

    for option in config_options.unwrap_or_default() {
        let category = str_field(option, "category");
        // Model and collaboration_mode choices use tern's model and interaction controls.
        if matches!(category, Some("model" | "collaboration_mode")) {
            continue;
        }
        let Some(id) =
            str_field(option, "id").and_then(|id| bounded_opaque_value(id, MAX_TEXT_LENGTH))
        else {
            continue;
        };
        if !seen.insert(id.to_owned()) {
            continue;
        }
        let description = bounded_text(str_field(option, "description"), MAX_DESCRIPTION_LENGTH);
        let label = bounded_text(str_field(option, "name"), MAX_TEXT_LENGTH);
        let descriptor = |control| ProviderOptionDescriptor {
            id: id.to_owned(),
            label: if label.is_empty() {
                id.to_owned()
            } else {
                label.clone()
            },
            description: (!description.is_empty()).then(|| description.clone()),
            control,
        };
        let is_mode = category == Some("mode");
        if str_field(option, "type") == Some("boolean") {
            has_mode_category |= is_mode;
            descriptors.push(descriptor(ProviderOptionControl::Boolean {
                current_value: option.get("currentValue").and_then(Value::as_bool),
                role: is_mode.then_some(ProviderOptionRole::Mode),
            }));
            if descriptors.len() == MAX_OPTION_DESCRIPTORS {
                return descriptors;
            }
            continue;
        }
        let choices = select_choices(
            flatten_select_choices(option.get("options").unwrap_or(&Value::Null))
                .into_iter()
                .map(|candidate| Candidate {
                    value: str_field(candidate, "value"),
                    name: str_field(candidate, "name"),
                    description: str_field(candidate, "description"),
                }),
        );
        if choices.is_empty() {
            seen.remove(id);
            continue;
        }
        has_mode_category |= is_mode;
        let is_thought_level = is_acp_thought_level_option(option);
        if is_thought_level {
            mirrored_mode_choice_sets
                .push(choices.iter().map(|choice| choice.id.clone()).collect());
        }
        let current_value = current_choice(choice_id(str_field(option, "currentValue")), &choices);
        let role = if is_thought_level {
            Some(ProviderOptionRole::Reasoning)
        } else {
            is_mode.then_some(ProviderOptionRole::Mode)
        };
        descriptors.push(descriptor(ProviderOptionControl::Select {
            options: choices,
            current_value,
            role,
        }));
        if descriptors.len() == MAX_OPTION_DESCRIPTORS {
            return descriptors;
        }
    }

    if let Some(mode_state) = mode_state.filter(|_| !has_mode_category) {
        let choices = select_choices(mode_state.available_modes.iter().map(|mode| Candidate {
            value: Some(mode.id),
            name: Some(mode.name),
            description: mode.description,
        }));
        let current_value = current_choice(choice_id(Some(mode_state.current_mode_id)), &choices);
        // Some agents duplicate modes in config options; show each control once.
        let duplicates_known_mode_descriptor = mirrored_mode_choice_sets.iter().any(|ids| {
            ids.len() == choices.len() && choices.iter().all(|choice| ids.contains(&choice.id))
        });
        if choices.len() > 1
            && !duplicates_known_mode_descriptor
            && !seen.contains(ACP_SESSION_MODE_OPTION_ID)
        {
            descriptors.push(ProviderOptionDescriptor {
                id: ACP_SESSION_MODE_OPTION_ID.to_owned(),
                label: "Mode".to_owned(),
                description: Some("Session mode advertised by the ACP agent.".to_owned()),
                control: ProviderOptionControl::Select {
                    options: choices,
                    current_value,
                    role: Some(ProviderOptionRole::Mode),
                },
            });
        }
    }

    descriptors.truncate(MAX_OPTION_DESCRIPTORS);
    descriptors
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn descriptors(config_options: Value, mode_state: Option<SessionModeStateRef<'_>>) -> Value {
        let options = config_options.as_array().cloned().unwrap_or_default();
        let descriptors = acp_provider_option_descriptors(Some(&options), mode_state.as_ref());
        serde_json::to_value(descriptors).unwrap()
    }

    fn ids(descriptors: &Value) -> Vec<&str> {
        descriptors
            .as_array()
            .unwrap()
            .iter()
            .map(|descriptor| descriptor["id"].as_str().unwrap())
            .collect()
    }

    fn mode(id: &'static str, name: &'static str) -> SessionModeRef<'static> {
        SessionModeRef {
            id,
            name,
            description: None,
        }
    }

    #[test]
    fn maps_non_model_select_options_and_excludes_model_and_collaboration_categories() {
        let descriptors = descriptors(
            json!([
                { "id": "model", "name": "Model", "category": "model", "type": "select",
                  "currentValue": "gpt-5.6-sol", "options": [{ "value": "gpt-5.6-sol", "name": "GPT-5.6-Sol" }] },
                { "id": "collaboration_mode", "name": "Collaboration mode", "category": "collaboration_mode",
                  "type": "select", "currentValue": "default",
                  "options": [{ "value": "default", "name": "Default" }, { "value": "plan", "name": "Plan" }] },
                { "id": "reasoning_effort", "name": "Reasoning effort", "category": "thought_level",
                  "type": "select", "currentValue": "medium",
                  "options": [{ "value": "low", "name": "Low" }, { "value": "medium", "name": "Medium", "description": "Balanced" }] },
                { "id": "permission_mode", "name": "Permission mode", "category": "mode", "type": "select",
                  "currentValue": "default",
                  "options": [{ "value": "default", "name": "Default" }, { "value": "bypass", "name": "Bypass" }] },
            ]),
            None,
        );
        let expected = json!([
            { "id": "reasoning_effort", "label": "Reasoning effort", "type": "select",
              "options": [{ "id": "low", "label": "Low" }, { "id": "medium", "label": "Medium", "description": "Balanced" }],
              "currentValue": "medium", "role": "reasoning" },
            { "id": "permission_mode", "label": "Permission mode", "type": "select",
              "options": [{ "id": "default", "label": "Default" }, { "id": "bypass", "label": "Bypass" }],
              "currentValue": "default", "role": "mode" },
        ]);
        assert_eq!(descriptors.to_string(), expected.to_string());
    }

    #[test]
    fn flattens_grouped_select_choices_and_drops_empty_or_duplicate_values() {
        let descriptors = descriptors(
            json!([{ "id": "sandbox", "name": "Sandbox", "type": "select", "currentValue": "workspace",
                "options": [
                    { "groupId": "standard", "name": "Standard",
                      "options": [{ "value": "workspace", "name": "Workspace" }, { "value": " ", "name": "Blank" }] },
                    { "groupId": "extra", "name": "Extra",
                      "options": [{ "value": "workspace", "name": "Duplicate" }, { "value": "full", "name": "Full" }] },
                ] }]),
            None,
        );
        let expected = json!([{ "id": "sandbox", "label": "Sandbox", "type": "select",
            "options": [{ "id": "workspace", "label": "Workspace" }, { "id": "full", "label": "Full" }],
            "currentValue": "workspace" }]);
        assert_eq!(descriptors.to_string(), expected.to_string());
    }

    #[test]
    fn maps_boolean_options_and_empty_choices() {
        let descriptors = descriptors(
            json!([
                { "id": "auto", "name": " ", "description": " Runs alone ", "category": "mode",
                  "type": "boolean", "currentValue": true },
                { "id": "level", "name": "Level", "type": "select", "currentValue": "",
                  "options": [{ "value": "", "name": "" }] },
            ]),
            Some(SessionModeStateRef {
                current_mode_id: "a",
                available_modes: vec![mode("a", "A"), mode("b", "B")],
            }),
        );
        let expected = json!([
            { "id": "auto", "label": "auto", "description": "Runs alone", "type": "boolean",
              "currentValue": true, "role": "mode" },
            { "id": "level", "label": "Level", "type": "select",
              "options": [{ "id": ACP_EMPTY_OPTION_VALUE, "label": ACP_EMPTY_OPTION_VALUE }],
              "currentValue": ACP_EMPTY_OPTION_VALUE },
        ]);
        assert_eq!(descriptors.to_string(), expected.to_string());
    }

    #[test]
    fn synthesizes_a_mode_descriptor_for_agents_without_a_mode_config_option() {
        let descriptors = descriptors(
            json!([]),
            Some(SessionModeStateRef {
                current_mode_id: "safe",
                available_modes: vec![
                    mode("safe", "Safe"),
                    SessionModeRef {
                        id: "yolo",
                        name: "YOLO",
                        description: Some("No approvals"),
                    },
                ],
            }),
        );
        let expected = json!([{ "id": ACP_SESSION_MODE_OPTION_ID, "label": "Mode",
            "description": "Session mode advertised by the ACP agent.", "type": "select",
            "options": [{ "id": "safe", "label": "Safe" }, { "id": "yolo", "label": "YOLO", "description": "No approvals" }],
            "currentValue": "safe", "role": "mode" }]);
        assert_eq!(descriptors.to_string(), expected.to_string());
    }

    #[test]
    fn suppresses_the_synthetic_mode_descriptor_when_modes_duplicate_a_config_option() {
        let descriptors = descriptors(
            json!([{ "id": "thinking", "name": "Thinking", "category": "thought_level", "type": "select",
                "currentValue": "medium",
                "options": [{ "value": "off", "name": "Thinking: off" }, { "value": "medium", "name": "Thinking: medium" }] }]),
            Some(SessionModeStateRef {
                current_mode_id: "medium",
                available_modes: vec![
                    mode("off", "Thinking: off"),
                    mode("medium", "Thinking: medium"),
                ],
            }),
        );
        assert_eq!(ids(&descriptors), ["thinking"]);
    }

    #[test]
    fn does_not_let_an_unrelated_select_option_hide_the_session_modes_api() {
        let descriptors = descriptors(
            json!([{ "id": "unrelated", "name": "Unrelated", "type": "select", "currentValue": "safe",
                "options": [{ "value": "safe", "name": "Safe" }, { "value": "yolo", "name": "YOLO" }] }]),
            Some(SessionModeStateRef {
                current_mode_id: "safe",
                available_modes: vec![mode("safe", "Safe"), mode("yolo", "YOLO")],
            }),
        );
        assert_eq!(ids(&descriptors), ["unrelated", ACP_SESSION_MODE_OPTION_ID]);
    }

    #[test]
    fn preserves_canonical_opaque_option_values_and_omits_values_the_wire_would_mutate() {
        let exact = "value:with:opaque-markers";
        let descriptors = descriptors(
            json!([{ "id": "opaque", "name": "Opaque", "type": "select", "currentValue": exact,
                "options": [
                    { "value": exact, "name": "Exact" },
                    { "value": " value with spaces ", "name": "Would be trimmed" },
                    { "value": "x".repeat(257), "name": "Too long" },
                ] }]),
            None,
        );
        assert_eq!(descriptors[0]["currentValue"], exact);
        assert_eq!(
            descriptors[0]["options"],
            json!([{ "id": exact, "label": "Exact" }])
        );
    }

    #[test]
    fn bounds_text_in_utf16_code_units() {
        assert_eq!(js_prefix("ab\u{1F600}c", 3), "ab");
        assert_eq!(js_prefix("ab\u{1F600}c", 4), "ab\u{1F600}");
        assert_eq!(bounded_text(Some("\u{FEFF} a "), 10), "a");
    }
}
