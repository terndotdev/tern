//! A model selection compiled into what Claude Code is started with (`claudeModelOptions.ts`).

use serde_json::{Map, Value, json};
use tern_server_provider::model_options::{
    ModelSelection, OptionDescriptor, option_descriptors, prompt_injected_effort,
};

use super::catalog::{FAMILY_ALIASES, ModelCatalog};

/// The settings a selection turns on or off, in the order upstream writes them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SelectionSettings {
    pub always_thinking_enabled: Option<bool>,
    pub fast_mode: Option<bool>,
    pub ultracode: Option<bool>,
}

impl SelectionSettings {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// As Claude's settings JSON: `{alwaysThinkingEnabled?, fastMode?, ultracode?}`.
    pub fn to_json(self) -> Map<String, Value> {
        let mut settings = Map::new();
        if let Some(thinking) = self.always_thinking_enabled {
            settings.insert("alwaysThinkingEnabled".into(), json!(thinking));
        }
        if let Some(fast) = self.fast_mode {
            settings.insert("fastMode".into(), json!(fast));
        }
        if let Some(ultracode) = self.ultracode {
            settings.insert("ultracode".into(), json!(ultracode));
        }
        settings
    }
}

/// `CompiledClaudeModelSelection`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledSelection {
    /// The model id Claude Code is sent.
    pub api_model_id: String,
    /// The effort Claude Code is sent.
    pub effort: Option<String>,
    /// An effort the composer writes into the prompt (`ultrathink`).
    pub prompt_effort: Option<String>,
    pub settings: SelectionSettings,
    /// The alias of a custom model named like one, which Claude Code would otherwise expand.
    pub pinned_alias: Option<String>,
    /// What two selections must share to run on the same query.
    pub query_identity: String,
}

impl CompiledSelection {
    /// `canApplyClaudeSelectionLive`: thinking needs a new process, and so does clearing the
    /// effort, so Claude reloads the user's settings instead of the model's defaults.
    pub fn can_apply_live(&self, next: &Self) -> bool {
        self.settings.always_thinking_enabled == next.settings.always_thinking_enabled
            && (next.effort.is_some() || self.effort.is_none())
            && self.pinned_alias == next.pinned_alias
    }

    /// `claudeLiveSelectionFlagSettings`: what a running query applies for the selection.
    pub fn flag_settings(&self) -> Value {
        let mut settings = Map::new();
        if let Some(effort) = &self.effort {
            settings.insert("effortLevel".into(), json!(effort));
        }
        settings.insert("fastMode".into(), json!(self.settings.fast_mode));
        settings.insert("ultracode".into(), json!(self.settings.ultracode));
        Value::Object(settings)
    }
}

/// `compileClaudeModelSelection`.
pub fn compile(selection: &ModelSelection, catalog: &ModelCatalog) -> CompiledSelection {
    let model = Some(selection.model.as_str());
    let capabilities = catalog.capabilities(model);
    let descriptors = option_descriptors(&capabilities, selection.options.as_deref());
    let supports_boolean = |id: &str| {
        descriptors
            .iter()
            .any(|descriptor| descriptor.is_boolean() && descriptor.id() == id)
    };
    let raw_effort = selection.text_option("effort");
    let resolved_effort = catalog.effort(model, raw_effort);
    let effort = catalog.normalize_effort(resolved_effort.as_deref(), model);
    let fast_mode =
        supports_boolean("fastMode").then(|| selection.flag_option("fastMode").unwrap_or(false));
    let in_catalog = catalog.model(model).is_some();
    let thinking = if !in_catalog || supports_boolean("thinking") {
        selection.flag_option("thinking")
    } else {
        None
    };
    let ultracode = descriptors.iter().find_map(|descriptor| match descriptor {
        OptionDescriptor::Boolean {
            id, current_value, ..
        } if id == "ultracode" => *current_value,
        _ => None,
    });
    let settings = SelectionSettings {
        always_thinking_enabled: thinking,
        fast_mode,
        ultracode,
    };
    let api_model_id = catalog.api_model_id(selection);
    let prompt_effort = prompt_injected_effort(&capabilities, raw_effort);
    // An alias the catalog routes a built-in model to is Claude Code's own and is not pinned.
    let pinned_alias = (FAMILY_ALIASES.contains(&api_model_id.as_str())
        && catalog.slug(&selection.model) == api_model_id)
        .then(|| api_model_id.clone());
    let query_identity = json!({
        "apiModelId": api_model_id,
        "effort": effort,
        "settings": settings.to_json(),
        "pinnedAlias": pinned_alias,
    })
    .to_string();
    CompiledSelection {
        api_model_id,
        effort,
        prompt_effort,
        settings,
        pinned_alias,
        query_identity,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::catalog::ModelCatalog;
    use super::*;

    fn catalog() -> ModelCatalog {
        serde_json::from_value(json!({ "models": [
            {
                "model": {
                    "slug": "claude-opus-5-5",
                    "aliases": ["opus"],
                    "capabilities": { "optionDescriptors": [
                        { "id": "effort", "label": "Reasoning", "type": "select", "options": [
                            { "id": "high", "label": "High", "isDefault": true },
                            { "id": "xhigh", "label": "Extra High" },
                            { "id": "ultrathink", "label": "Ultrathink" },
                        ], "promptInjectedValues": ["ultrathink"] },
                        { "id": "fastMode", "label": "Fast", "type": "boolean" },
                        { "id": "ultracode", "label": "Ultracode", "type": "boolean" },
                    ] },
                },
            },
            {
                "model": { "slug": "opus", "isCustom": true, "capabilities": { "optionDescriptors": [] } },
            },
        ] }))
        .unwrap()
    }

    fn selection(value: Value) -> ModelSelection {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn a_selection_compiles_to_the_model_effort_and_settings_claude_code_runs() {
        let compiled = compile(
            &selection(json!({
                "instanceId": "claudeAgent",
                "model": "claude-opus-5-5",
                "options": [
                    { "id": "effort", "value": "ultracode" },
                    { "id": "thinking", "value": false },
                ],
            })),
            &catalog(),
        );
        assert_eq!(compiled.api_model_id, "claude-opus-5-5");
        // The old Ultracode effort runs at xhigh with the toggle on.
        assert_eq!(compiled.effort.as_deref(), Some("xhigh"));
        assert_eq!(
            compiled.settings,
            SelectionSettings {
                // The catalog's model offers no thinking toggle, so the selection's is ignored.
                always_thinking_enabled: None,
                fast_mode: Some(false),
                ultracode: Some(true),
            }
        );
        assert_eq!(compiled.pinned_alias, None);
        assert_eq!(
            compiled.query_identity,
            r#"{"apiModelId":"claude-opus-5-5","effort":"xhigh","settings":{"fastMode":false,"ultracode":true},"pinnedAlias":null}"#
        );
    }

    #[test]
    fn an_ultrathink_effort_goes_in_the_prompt_and_a_custom_alias_model_is_pinned() {
        let catalog = catalog();
        let ultrathink = compile(
            &selection(json!({
                "model": "claude-opus-5-5",
                "options": [{ "id": "effort", "value": "ultrathink" }],
            })),
            &catalog,
        );
        assert_eq!(ultrathink.prompt_effort.as_deref(), Some("ultrathink"));
        assert_eq!(ultrathink.effort.as_deref(), Some("high"));

        // `opus` is the custom model's own slug, so Claude Code must not expand it.
        let custom = compile(&selection(json!({ "model": "opus" })), &catalog);
        assert_eq!(custom.pinned_alias.as_deref(), Some("opus"));
        // A model outside the catalog keeps the thinking the selection asks for.
        let outside = compile(
            &selection(json!({
                "model": "claude-next",
                "options": [{ "id": "thinking", "value": true }],
            })),
            &catalog,
        );
        assert_eq!(outside.settings.always_thinking_enabled, Some(true));
        assert_eq!(outside.api_model_id, "claude-next");
    }
}
