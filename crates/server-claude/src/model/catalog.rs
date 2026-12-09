//! Claude's model catalog as the adapter reads it (`provider/ClaudeModelCatalog.ts`): which
//! model a slug or alias names, the effort and model id Claude Code is sent, and the context
//! window a selection runs with.
//!
//! The catalog itself (the model manifest, custom models, the CLI's reported models) is built
//! by the provider registry, which stays in the bridge until step 18o; the adapter gets it
//! from its host.

use std::collections::{BTreeMap, HashMap};

use serde::{Deserialize, Serialize};
use tern_server_provider::model_options::{
    ModelCapabilities, ModelSelection, OptionValue, current_text, current_value, option_descriptors,
};

/// A model as the provider lists it (`ServerProviderModel`), as far as the adapter reads it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogModelInfo {
    pub slug: String,
    #[serde(default)]
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aliases: Option<Vec<String>>,
    #[serde(default)]
    pub is_custom: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<ModelCapabilities>,
}

/// How Claude Code runs a model (`ClaudeCodeProfile`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClaudeCodeProfile {
    /// The effort sent for each one offered; `null` sends none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort_map: Option<BTreeMap<String, Option<String>>>,
    /// What an option's value appends to the model id, such as `[1m]` for a context window.
    /// Kept in the manifest's order, which decides the first suffix that applies.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_suffixes: Option<serde_json::Map<String, serde_json::Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window_tokens: Option<HashMap<String, f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fixed_context_window_tokens: Option<f64>,
}

/// One model of the catalog (`ClaudeCatalogModel`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogModel {
    pub model: CatalogModelInfo,
    #[serde(default)]
    pub runtime: ClaudeCodeProfile,
    /// What to send Claude Code instead of the slug, from its own model list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_model: Option<String>,
}

/// The catalog (`ClaudeModelCatalog`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ModelCatalog {
    #[serde(default)]
    pub models: Vec<CatalogModel>,
}

/// Claude Code's effort levels, lowest first.
pub const EFFORT_LEVELS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];

/// The family aliases Claude Code expands to its own models.
pub const FAMILY_ALIASES: [&str; 4] = ["opus", "sonnet", "haiku", "fable"];

/// A model id without the context window Claude Code appends to it (`[1m]`).
pub fn strip_context_window_suffix(value: &str) -> &str {
    let trimmed = match value.strip_suffix(']') {
        Some(head) => head.rfind('[').map_or(value, |open| {
            if head[open + 1..].contains(']') {
                value
            } else {
                &value[..open]
            }
        }),
        None => value,
    };
    tern_server_provider::js::js_trim(trimmed)
}

/// What a cloud backend adds to a first-party id: Bedrock's region prefix and version
/// (`us.anthropic.claude-opus-4-6-v1`) and Vertex's `@<date>`.
pub fn strip_backend_decoration(wire_model: &str) -> String {
    let mut model = wire_model;
    // `^(?:[a-z-]+\.)?anthropic\.`
    if let Some(index) = model.find("anthropic.") {
        let prefix = &model[..index];
        let plain = prefix.is_empty()
            || (prefix.ends_with('.')
                && prefix[..prefix.len() - 1]
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b == b'-')
                && prefix.len() > 1);
        if plain {
            model = &model[index + "anthropic.".len()..];
        }
    }
    let mut model = model.to_owned();
    // `-v\d+(?::\d+)?$`
    if let Some(index) = model.rfind("-v") {
        let tail = &model[index + 2..];
        let (major, minor) = tail
            .split_once(':')
            .map_or((tail, None), |(major, minor)| (major, Some(minor)));
        let digits = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
        if digits(major) && minor.is_none_or(digits) {
            model.truncate(index);
        }
    }
    // `@[^@]*$`
    if let Some(index) = model.rfind('@') {
        model.truncate(index);
    }
    model
}

impl ModelCatalog {
    /// `resolveClaudeCatalogModel`: the model a slug names, else the first whose alias it is
    /// (case aside).
    pub fn model(&self, slug_or_alias: Option<&str>) -> Option<&CatalogModel> {
        let value = tern_server_provider::js::js_trim(slug_or_alias?);
        if value.is_empty() {
            return None;
        }
        self.models
            .iter()
            .find(|entry| entry.model.slug == value)
            .or_else(|| {
                let lowered = value.to_lowercase();
                self.models.iter().find(|entry| {
                    entry
                        .model
                        .aliases
                        .iter()
                        .flatten()
                        .any(|alias| alias.to_lowercase() == lowered)
                })
            })
    }

    /// `resolveClaudeModelSlug`.
    pub fn slug<'a>(&'a self, slug_or_alias: &'a str) -> &'a str {
        self.model(Some(slug_or_alias))
            .map_or(slug_or_alias, |entry| entry.model.slug.as_str())
    }

    /// `resolveClaudeReportedModelSlug`: Claude reports dated ids (`claude-opus-4-5-20251101`)
    /// the catalog may not list.
    pub fn reported_slug(&self, reported: &str) -> String {
        let undated = strip_date_suffix(reported);
        self.model(Some(reported))
            .or_else(|| self.model(Some(undated)))
            .map_or_else(|| reported.to_owned(), |entry| entry.model.slug.clone())
    }

    /// `getClaudeCatalogModelCapabilities`.
    pub fn capabilities(&self, slug_or_alias: Option<&str>) -> ModelCapabilities {
        self.model(slug_or_alias)
            .and_then(|entry| entry.model.capabilities.clone())
            .unwrap_or_default()
    }

    /// `resolveClaudeCatalogEffort`: the effort a selection's raw value picks. For a model the
    /// catalog does not list, only one of Claude Code's levels counts.
    pub fn effort(&self, model: Option<&str>, raw: Option<&str>) -> Option<String> {
        if self.model(model).is_none() {
            let effort = tern_server_provider::js::js_trim(raw?);
            return EFFORT_LEVELS.contains(&effort).then(|| effort.to_owned());
        }
        let caps = self.capabilities(model);
        let selection = raw.filter(|raw| !raw.is_empty()).map(|raw| {
            vec![tern_server_provider::model_options::OptionSelection {
                id: "effort".into(),
                value: OptionValue::Text(raw.to_owned()),
            }]
        });
        current_text(&caps, selection.as_deref(), "effort")
    }

    /// `normalizeClaudeCatalogEffort`: the effort Claude Code is sent for the one picked.
    pub fn normalize_effort(&self, effort: Option<&str>, model: Option<&str>) -> Option<String> {
        let effort = effort.filter(|effort| !effort.is_empty())?;
        let mapped = self
            .model(model)
            .and_then(|entry| entry.runtime.effort_map.as_ref())
            .and_then(|map| map.get(effort));
        match mapped {
            Some(sent) => sent.clone(),
            None => Some(effort.to_owned()),
        }
    }

    /// `resolveClaudeCatalogApiModelId`: the model id Claude Code is sent, with the suffix the
    /// first option that has one appends.
    pub fn api_model_id(&self, selection: &ModelSelection) -> String {
        let entry = self.model(Some(&selection.model));
        let slug = entry
            .and_then(|entry| entry.api_model.clone())
            .or_else(|| entry.map(|entry| entry.model.slug.clone()))
            .unwrap_or_else(|| selection.model.clone());
        let Some(entry) = entry else {
            return slug;
        };
        let caps = entry.model.capabilities.clone().unwrap_or_default();
        let descriptors = option_descriptors(&caps, selection.options.as_deref());
        for (option_id, suffixes) in entry.runtime.model_suffixes.iter().flatten() {
            let value = current_value(
                descriptors
                    .iter()
                    .find(|descriptor| descriptor.id() == option_id),
            );
            if let Some(OptionValue::Text(value)) = value
                && let Some(suffix) = suffixes
                    .get(&value)
                    .and_then(serde_json::Value::as_str)
                    .filter(|suffix| !suffix.is_empty())
            {
                return format!("{slug}{suffix}");
            }
        }
        slug
    }

    /// `resolveClaudeCatalogContextWindowTokens`: the model's fixed window, else the one its
    /// context window option picks.
    pub fn context_window_tokens(&self, selection: Option<&ModelSelection>) -> Option<f64> {
        let entry = self.model(selection.map(|selection| selection.model.as_str()))?;
        if let Some(fixed) = entry.runtime.fixed_context_window_tokens
            && fixed != 0.0
        {
            return Some(fixed);
        }
        let caps = entry.model.capabilities.clone().unwrap_or_default();
        let raw = selection
            .and_then(|selection| selection.text_option("contextWindow"))
            .filter(|raw| !raw.is_empty());
        let selections = raw.map(|raw| {
            vec![tern_server_provider::model_options::OptionSelection {
                id: "contextWindow".into(),
                value: OptionValue::Text(raw.to_owned()),
            }]
        });
        let window = current_text(&caps, selections.as_deref(), "contextWindow")?;
        entry
            .runtime
            .context_window_tokens
            .as_ref()?
            .get(&window)
            .copied()
    }

    /// `withClaudeCodeModelRoutes`: on Bedrock, Vertex and similar backends Claude Code does not
    /// take the first-party slug, so each model it reports under a backend id is sent as the id
    /// it reported (`value`), often a family alias pointed at the backend's model.
    pub fn with_model_routes(&self, reported: &[(String, Option<String>)]) -> Self {
        let mut routes: Vec<(String, String)> = Vec::new();
        for (value, resolved) in reported {
            if value == "default" {
                continue;
            }
            let wire = strip_context_window_suffix(resolved.as_deref().unwrap_or(value));
            let first_party = strip_backend_decoration(wire);
            if first_party == wire {
                continue;
            }
            let Some(entry) = self.model(Some(&first_party)) else {
                continue;
            };
            if routes.iter().any(|(slug, _)| *slug == entry.model.slug) {
                continue;
            }
            routes.push((
                entry.model.slug.clone(),
                strip_context_window_suffix(value).to_owned(),
            ));
        }
        if routes.is_empty() {
            return self.clone();
        }
        Self {
            models: self
                .models
                .iter()
                .map(
                    |entry| match routes.iter().find(|(slug, _)| *slug == entry.model.slug) {
                        Some((_, api_model)) => CatalogModel {
                            api_model: Some(api_model.clone()),
                            ..entry.clone()
                        },
                        None => entry.clone(),
                    },
                )
                .collect(),
        }
    }
}

/// `reported.replace(/-\d{8}$/, "")`.
fn strip_date_suffix(reported: &str) -> &str {
    match reported.len().checked_sub(9) {
        Some(index)
            if reported.is_char_boundary(index)
                && reported[index..].starts_with('-')
                && reported[index + 1..].bytes().all(|b| b.is_ascii_digit()) =>
        {
            &reported[..index]
        }
        _ => reported,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    pub(crate) fn catalog() -> ModelCatalog {
        serde_json::from_value(json!({ "models": [
            {
                "model": {
                    "slug": "claude-opus-5-5",
                    "name": "Claude Opus 5.5",
                    "aliases": ["opus"],
                    "isCustom": false,
                    "capabilities": { "optionDescriptors": [
                        { "id": "effort", "label": "Reasoning", "type": "select", "options": [
                            { "id": "low", "label": "Low" },
                            { "id": "high", "label": "High", "isDefault": true },
                            { "id": "max", "label": "Max" },
                        ] },
                        { "id": "contextWindow", "label": "Context", "type": "select", "options": [
                            { "id": "200k", "label": "200k", "isDefault": true },
                            { "id": "1m", "label": "1M" },
                        ] },
                        { "id": "thinking", "label": "Thinking", "type": "boolean" },
                    ] },
                },
                "runtime": {
                    "effortMap": { "max": "xhigh", "low": null },
                    "modelSuffixes": { "contextWindow": { "1m": "[1m]" } },
                    "contextWindowTokens": { "200k": 200000, "1m": 1000000 },
                },
            },
            {
                "model": { "slug": "claude-haiku-5-5", "name": "Claude Haiku 5.5", "aliases": ["haiku"] },
                "runtime": { "fixedContextWindowTokens": 200000 },
            },
        ] }))
        .unwrap()
    }

    fn selection(value: serde_json::Value) -> ModelSelection {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn a_slug_or_alias_names_its_model_and_dated_ids_their_undated_one() {
        let catalog = catalog();
        assert_eq!(catalog.slug("OPUS"), "claude-opus-5-5");
        assert_eq!(catalog.slug("gpt"), "gpt");
        assert_eq!(
            catalog.reported_slug("claude-opus-5-5-20260101"),
            "claude-opus-5-5"
        );
        assert_eq!(
            catalog.reported_slug("claude-unknown-20260101"),
            "claude-unknown-20260101"
        );
    }

    #[test]
    fn the_effort_sent_follows_the_catalog_s_map_and_unknown_models_take_only_claude_s_levels() {
        let catalog = catalog();
        let opus = Some("claude-opus-5-5");
        assert_eq!(catalog.effort(opus, Some("max")).as_deref(), Some("max"));
        assert_eq!(catalog.effort(opus, Some("bogus")).as_deref(), Some("high"));
        assert_eq!(
            catalog.normalize_effort(Some("max"), opus).as_deref(),
            Some("xhigh")
        );
        assert_eq!(catalog.normalize_effort(Some("low"), opus), None);
        assert_eq!(
            catalog.normalize_effort(Some("high"), opus).as_deref(),
            Some("high")
        );
        assert_eq!(
            catalog.effort(Some("custom"), Some(" max ")).as_deref(),
            Some("max")
        );
        assert_eq!(catalog.effort(Some("custom"), Some("ultra")), None);
    }

    #[test]
    fn the_model_id_carries_the_context_window_suffix_and_a_backend_route() {
        let catalog = catalog();
        let one_million = selection(json!({
            "model": "opus", "options": [{ "id": "contextWindow", "value": "1m" }],
        }));
        assert_eq!(catalog.api_model_id(&one_million), "claude-opus-5-5[1m]");
        assert_eq!(
            catalog.context_window_tokens(Some(&one_million)),
            Some(1_000_000.0)
        );
        let plain = selection(json!({ "model": "claude-opus-5-5" }));
        assert_eq!(catalog.api_model_id(&plain), "claude-opus-5-5");
        assert_eq!(catalog.context_window_tokens(Some(&plain)), Some(200_000.0));
        assert_eq!(
            catalog.context_window_tokens(Some(&selection(json!({ "model": "haiku" })))),
            Some(200_000.0)
        );

        let routed = catalog.with_model_routes(&[
            ("default".into(), None),
            (
                "opus".into(),
                Some("us.anthropic.claude-opus-5-5-v1[1m]".into()),
            ),
            ("haiku".into(), Some("claude-haiku-5-5".into())),
        ]);
        assert_eq!(routed.api_model_id(&plain), "opus");
        assert_eq!(routed.api_model_id(&one_million), "opus[1m]");
        assert_eq!(
            routed.api_model_id(&selection(json!({ "model": "haiku" }))),
            "claude-haiku-5-5"
        );
    }

    #[test]
    fn backend_decorations_come_off_first_party_ids() {
        assert_eq!(
            strip_backend_decoration("us.anthropic.claude-opus-4-6-v1"),
            "claude-opus-4-6"
        );
        assert_eq!(
            strip_backend_decoration("anthropic.claude-opus-4-6-v2:0"),
            "claude-opus-4-6"
        );
        assert_eq!(
            strip_backend_decoration("claude-opus-4-6@20250101"),
            "claude-opus-4-6"
        );
        assert_eq!(
            strip_backend_decoration("claude-opus-4-6"),
            "claude-opus-4-6"
        );
        assert_eq!(
            strip_context_window_suffix("claude-opus-4-6[1m]"),
            "claude-opus-4-6"
        );
    }
}
