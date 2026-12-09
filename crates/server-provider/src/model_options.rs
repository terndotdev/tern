//! A model selection's options against a model's option descriptors, as upstream's
//! `packages/shared/src/model.ts` reads them: which value an option has once the selection is
//! applied, and what a selection names.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// One option's value in a selection (`ProviderOptionSelection.value`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum OptionValue {
    Text(String),
    Flag(bool),
}

/// One option a selection sets (`ProviderOptionSelection`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OptionSelection {
    pub id: String,
    pub value: OptionValue,
}

/// A model selection (`ModelSelection`), as far as an adapter reads it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelSelection {
    #[serde(default)]
    pub instance_id: String,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub options: Option<Vec<OptionSelection>>,
}

impl ModelSelection {
    /// The selection a JSON value encodes, `None` when it does not encode one.
    pub fn from_value(value: &Value) -> Option<Self> {
        serde_json::from_value(value.clone()).ok()
    }

    /// `getModelSelectionStringOptionValue`.
    pub fn text_option(&self, id: &str) -> Option<&str> {
        match raw_value(self.options.as_deref(), id) {
            Some(OptionValue::Text(text)) => Some(text),
            _ => None,
        }
    }

    /// `getModelSelectionBooleanOptionValue`.
    pub fn flag_option(&self, id: &str) -> Option<bool> {
        match raw_value(self.options.as_deref(), id) {
            Some(OptionValue::Flag(flag)) => Some(*flag),
            _ => None,
        }
    }
}

/// One choice of a select option.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Choice {
    pub id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_default: Option<bool>,
}

impl Choice {
    fn is_default(&self) -> bool {
        self.is_default == Some(true)
    }
}

/// An option a model offers (`ProviderOptionDescriptor`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum OptionDescriptor {
    #[serde(rename_all = "camelCase")]
    Select {
        id: String,
        #[serde(default)]
        label: String,
        #[serde(default)]
        options: Vec<Choice>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        current_value: Option<String>,
        /// Values the composer writes into the prompt instead of sending (Claude's
        /// `ultrathink`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        prompt_injected_values: Option<Vec<String>>,
    },
    #[serde(rename_all = "camelCase")]
    Boolean {
        id: String,
        #[serde(default)]
        label: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        current_value: Option<bool>,
    },
}

impl OptionDescriptor {
    pub fn id(&self) -> &str {
        match self {
            Self::Select { id, .. } | Self::Boolean { id, .. } => id,
        }
    }

    pub fn is_boolean(&self) -> bool {
        matches!(self, Self::Boolean { .. })
    }
}

/// A model's options (`ModelCapabilities`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelCapabilities {
    #[serde(default)]
    pub option_descriptors: Vec<OptionDescriptor>,
}

fn raw_value<'a>(selections: Option<&'a [OptionSelection]>, id: &str) -> Option<&'a OptionValue> {
    selections?
        .iter()
        .find(|selection| selection.id == id)
        .map(|selection| &selection.value)
}

fn trimmed(raw: Option<&str>) -> Option<&str> {
    raw.map(str::trim).filter(|text| !text.is_empty())
}

fn default_choice(options: &[Choice]) -> Option<String> {
    options
        .iter()
        .find(|choice| choice.is_default())
        .map(|choice| choice.id.clone())
}

/// `resolveDescriptorChoiceValue`: the choice `raw` picks, else the descriptor's own value or
/// its default. A prompt-injected value that is also a choice picks the default, since it is not
/// sent.
fn resolve_choice(
    options: &[Choice],
    current_value: Option<&str>,
    prompt_injected: Option<&[String]>,
    raw: Option<&str>,
) -> Option<String> {
    let fallback = || {
        current_value
            .map(str::to_owned)
            .or_else(|| default_choice(options))
    };
    let Some(raw) = trimmed(raw) else {
        return fallback();
    };
    if options.is_empty() {
        return Some(raw.to_owned());
    }
    let offered = options.iter().any(|choice| choice.id == raw);
    if offered && prompt_injected.is_some_and(|values| values.iter().any(|value| value == raw)) {
        return default_choice(options);
    }
    if offered {
        return Some(raw.to_owned());
    }
    fallback()
}

/// `withLegacyUltracodeEffort`: Ultracode was an effort level before it became its own toggle,
/// and that level ran at `xhigh`.
pub fn with_legacy_ultracode_effort(
    descriptors: &[OptionDescriptor],
    selections: Option<&[OptionSelection]>,
) -> Option<Vec<OptionSelection>> {
    let legacy = matches!(raw_value(selections, "effort"), Some(OptionValue::Text(effort)) if effort == "ultracode");
    let has_toggle = descriptors
        .iter()
        .any(|descriptor| descriptor.id() == "ultracode" && descriptor.is_boolean());
    let selections = selections.map(<[OptionSelection]>::to_vec);
    if !legacy || !has_toggle {
        return selections;
    }
    let mut upgraded: Vec<OptionSelection> = selections
        .clone()
        .unwrap_or_default()
        .into_iter()
        .map(|selection| {
            if selection.id == "effort" && selection.value == OptionValue::Text("ultracode".into())
            {
                OptionSelection {
                    id: "effort".into(),
                    value: OptionValue::Text("xhigh".into()),
                }
            } else {
                selection
            }
        })
        .collect();
    if raw_value(selections.as_deref(), "ultracode").is_none() {
        upgraded.push(OptionSelection {
            id: "ultracode".into(),
            value: OptionValue::Flag(true),
        });
    }
    Some(upgraded)
}

/// `getProviderOptionDescriptors`: the model's options with the selection applied, each
/// select's current value resolved to a choice it offers.
pub fn option_descriptors(
    capabilities: &ModelCapabilities,
    selections: Option<&[OptionSelection]>,
) -> Vec<OptionDescriptor> {
    let selections = with_legacy_ultracode_effort(&capabilities.option_descriptors, selections);
    capabilities
        .option_descriptors
        .iter()
        .map(|descriptor| {
            let raw = raw_value(selections.as_deref(), descriptor.id());
            with_current_value(descriptor.clone(), raw)
        })
        .collect()
}

/// `withDescriptorCurrentValue`, with the selection's value or, without one, the descriptor's.
fn with_current_value(descriptor: OptionDescriptor, raw: Option<&OptionValue>) -> OptionDescriptor {
    match descriptor {
        OptionDescriptor::Boolean {
            id,
            label,
            current_value,
        } => OptionDescriptor::Boolean {
            id,
            label,
            current_value: match raw {
                Some(OptionValue::Flag(flag)) => Some(*flag),
                _ => current_value,
            },
        },
        OptionDescriptor::Select {
            id,
            label,
            options,
            current_value,
            prompt_injected_values,
        } => {
            let raw_text = match raw {
                Some(OptionValue::Text(text)) => Some(text.as_str()),
                // A selection that is not text leaves the descriptor's own value.
                _ => current_value.as_deref(),
            };
            let current_value = resolve_choice(
                &options,
                current_value.as_deref(),
                prompt_injected_values.as_deref(),
                raw_text,
            );
            OptionDescriptor::Select {
                id,
                label,
                options,
                current_value,
                prompt_injected_values,
            }
        }
    }
}

/// `getProviderOptionCurrentValue` without a reported selection, as the adapters call it when
/// they build what to send: a boolean's value, else a select's value or its default choice.
pub fn current_value(descriptor: Option<&OptionDescriptor>) -> Option<OptionValue> {
    match descriptor? {
        OptionDescriptor::Boolean { current_value, .. } => current_value.map(OptionValue::Flag),
        OptionDescriptor::Select {
            current_value,
            options,
            ..
        } => current_value
            .clone()
            .filter(|value| !value.is_empty())
            .or_else(|| default_choice(options))
            .map(OptionValue::Text),
    }
}

/// The current value of option `id` once `selections` apply, when it is text.
pub fn current_text(
    capabilities: &ModelCapabilities,
    selections: Option<&[OptionSelection]>,
    id: &str,
) -> Option<String> {
    let descriptors = option_descriptors(capabilities, selections);
    match current_value(descriptors.iter().find(|descriptor| descriptor.id() == id)) {
        Some(OptionValue::Text(text)) => Some(text),
        _ => None,
    }
}

/// `resolvePromptInjectedEffort`: the effort when it is one the composer writes into the prompt.
pub fn prompt_injected_effort(
    capabilities: &ModelCapabilities,
    raw: Option<&str>,
) -> Option<String> {
    let raw = trimmed(raw)?;
    option_descriptors(capabilities, None)
        .iter()
        .any(|descriptor| {
            matches!(
                descriptor,
                OptionDescriptor::Select { prompt_injected_values: Some(values), .. }
                    if values.iter().any(|value| value == raw)
            )
        })
        .then(|| raw.to_owned())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn capabilities(value: Value) -> ModelCapabilities {
        serde_json::from_value(value).unwrap()
    }

    fn selections(value: Value) -> Vec<OptionSelection> {
        serde_json::from_value(value).unwrap()
    }

    fn effort_and_ultracode() -> ModelCapabilities {
        capabilities(json!({ "optionDescriptors": [
            { "id": "effort", "label": "Reasoning", "type": "select", "options": [
                { "id": "low", "label": "Low" },
                { "id": "high", "label": "High", "isDefault": true },
                { "id": "xhigh", "label": "Extra High" },
                { "id": "ultrathink", "label": "Ultrathink" },
            ], "promptInjectedValues": ["ultrathink"] },
            { "id": "ultracode", "label": "Ultracode", "type": "boolean" },
        ] }))
    }

    #[test]
    fn a_select_takes_an_offered_choice_and_otherwise_its_default() {
        let caps = effort_and_ultracode();
        let effort = |raw: Value| current_text(&caps, Some(&selections(raw)), "effort");
        assert_eq!(
            effort(json!([{ "id": "effort", "value": "low" }])).as_deref(),
            Some("low")
        );
        assert_eq!(
            effort(json!([{ "id": "effort", "value": "huge" }])).as_deref(),
            Some("high")
        );
        assert_eq!(effort(json!([])).as_deref(), Some("high"));
        // A value the composer writes into the prompt is not sent, so the default runs.
        assert_eq!(
            effort(json!([{ "id": "effort", "value": "ultrathink" }])).as_deref(),
            Some("high")
        );
        assert_eq!(
            prompt_injected_effort(&caps, Some(" ultrathink ")).as_deref(),
            Some("ultrathink")
        );
        assert_eq!(prompt_injected_effort(&caps, Some("low")), None);
    }

    #[test]
    fn the_old_ultracode_effort_runs_at_xhigh_with_the_toggle_on() {
        let caps = effort_and_ultracode();
        let applied = option_descriptors(
            &caps,
            Some(&selections(
                json!([{ "id": "effort", "value": "ultracode" }]),
            )),
        );
        assert_eq!(
            current_value(
                applied
                    .iter()
                    .find(|descriptor| descriptor.id() == "effort")
            ),
            Some(OptionValue::Text("xhigh".into()))
        );
        assert_eq!(
            current_value(
                applied
                    .iter()
                    .find(|descriptor| descriptor.id() == "ultracode")
            ),
            Some(OptionValue::Flag(true))
        );
        // A toggle the selection already sets keeps its value.
        let kept = option_descriptors(
            &caps,
            Some(&selections(json!([
                { "id": "effort", "value": "ultracode" },
                { "id": "ultracode", "value": false },
            ]))),
        );
        assert_eq!(
            current_value(
                kept.iter()
                    .find(|descriptor| descriptor.id() == "ultracode")
            ),
            Some(OptionValue::Flag(false))
        );
    }

    #[test]
    fn a_select_with_no_choices_takes_any_value() {
        let caps = capabilities(json!({ "optionDescriptors": [
            { "id": "contextWindow", "label": "Context", "type": "select", "options": [] },
        ] }));
        assert_eq!(
            current_text(
                &caps,
                Some(&selections(
                    json!([{ "id": "contextWindow", "value": " 1m " }])
                )),
                "contextWindow"
            )
            .as_deref(),
            Some("1m")
        );
        assert_eq!(current_text(&caps, None, "contextWindow"), None);
    }
}
