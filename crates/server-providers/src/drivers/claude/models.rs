//! Claude's models (`ClaudeModelCatalog.ts`): the manifest's catalog with the Claude Code
//! versions each model needs, the instance's custom models, the models the CLI reports and the
//! effort caps its settings set.

use std::cmp::Ordering;

use serde_json::{Value, json};
use tern_server_claude::model::ModelCatalog;
use tern_server_claude::model::catalog::{
    EFFORT_LEVELS, FAMILY_ALIASES, strip_backend_decoration, strip_context_window_suffix,
};
use tern_server_provider::model_options::ModelCapabilities;
use tern_server_provider::semver;

use crate::manifest::Manifest;

use super::DRIVER;

/// One model of the catalog (`ClaudeCatalogModel`).
#[derive(Clone, Debug, PartialEq)]
pub struct CatalogEntry {
    /// The model as a snapshot lists it (`ServerProviderModel`).
    pub model: Value,
    /// How Claude Code runs it (`ClaudeCodeProfile`).
    pub runtime: Value,
    pub min_version: Option<String>,
    pub max_version_exclusive: Option<String>,
}

/// Claude's catalog (`ClaudeModelCatalog`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ClaudeCatalog {
    pub models: Vec<CatalogEntry>,
}

fn text(value: &Value) -> Option<String> {
    value
        .as_str()
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

/// `resolveClaudeModelCatalog`: the manifest's catalog now, else the bundled one. The manifest
/// only holds manifests whose Claude adapter metadata reads, so no entry is refused here.
pub fn resolve(manifest: &Manifest) -> ClaudeCatalog {
    let Some(catalog) = manifest
        .catalog(DRIVER)
        .or_else(|| manifest.bundled_catalog(DRIVER))
    else {
        return ClaudeCatalog::default();
    };
    let models = catalog
        .models
        .iter()
        .map(|entry| {
            let mut model = catalog.server_model(entry);
            model["capabilities"] = with_ultracode_toggle(&model["capabilities"]);
            let compatibility = &entry.adapter["claudeCode"];
            CatalogEntry {
                model,
                runtime: entry.profile_adapter["claudeCode"].clone(),
                min_version: text(&compatibility["minVersion"]),
                max_version_exclusive: text(&compatibility["maxVersionExclusive"]),
            }
        })
        .collect();
    ClaudeCatalog { models }
}

/// `withUltracodeToggle`: Ultracode is an effort level in the manifest, which released servers
/// read, and a toggle for clients. It ran at `xhigh`, so a model that offered it keeps `xhigh`
/// and its default moves there.
pub fn with_ultracode_toggle(capabilities: &Value) -> Value {
    let Some(descriptors) = capabilities["optionDescriptors"].as_array() else {
        return capabilities.clone();
    };
    let Some(index) = descriptors.iter().position(|descriptor| {
        descriptor["id"] == "effort"
            && descriptor["type"] == "select"
            && descriptor["options"]
                .as_array()
                .is_some_and(|options| options.iter().any(|option| option["id"] == "ultracode"))
    }) else {
        return capabilities.clone();
    };
    let effort = &descriptors[index];
    let options = effort["options"].as_array().cloned().unwrap_or_default();
    let default = effort
        .get("currentValue")
        .filter(|value| !value.is_null())
        .or_else(|| {
            options
                .iter()
                .find(|option| truthy(&option["isDefault"]))
                .map(|option| &option["id"])
        });
    let by_default = default.is_some_and(|value| value == "ultracode");
    let has_xhigh = options.iter().any(|option| option["id"] == "xhigh");
    let mut next = Vec::new();
    for option in &options {
        let is_default = option.get("isDefault").cloned();
        let mut rest = option.clone();
        if let Some(object) = rest.as_object_mut() {
            object.shift_remove("isDefault");
        }
        if option["id"] == "ultracode" {
            if !has_xhigh {
                let mut xhigh = json!({ "id": "xhigh", "label": "Extra High" });
                if let Some(is_default) = is_default.filter(truthy) {
                    xhigh["isDefault"] = is_default;
                }
                next.push(xhigh);
            }
        } else if by_default && option["id"] == "xhigh" {
            rest["isDefault"] = json!(true);
            next.push(rest);
        } else {
            if let Some(is_default) = is_default.filter(|value| truthy(value) && !by_default) {
                rest["isDefault"] = is_default;
            }
            next.push(rest);
        }
    }
    let mut effort = effort.clone();
    if effort["currentValue"] == "ultracode" {
        effort["currentValue"] = json!("xhigh");
    }
    effort["options"] = Value::Array(next);
    let mut toggle = json!({ "id": "ultracode", "label": "Ultracode", "type": "boolean" });
    if by_default {
        toggle["currentValue"] = json!(true);
    }
    let mut descriptors = descriptors.clone();
    descriptors.splice(index..=index, [effort, toggle]);
    json!({ "optionDescriptors": descriptors })
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(number) => number.as_f64().is_some_and(|number| number != 0.0),
        Value::String(text) => !text.is_empty(),
        _ => true,
    }
}

/// One custom model of the instance (`CustomModelDefinition`).
#[derive(Clone, Debug, PartialEq)]
pub struct CustomModel {
    pub slug: String,
    pub name: String,
    pub capabilities: Option<Value>,
}

/// `readCustomModelEntries`: slugs and `{slug, name?, capabilities?}` entries, trimmed, the
/// first of each slug, capabilities that do not read dropped.
pub fn custom_models(value: &Value) -> Vec<CustomModel> {
    let mut entries: Vec<CustomModel> = Vec::new();
    for raw in value.as_array().into_iter().flatten() {
        let (slug, record) = match raw {
            Value::String(slug) => (Some(slug.as_str()), None),
            Value::Object(record) => (record.get("slug").and_then(Value::as_str), Some(record)),
            _ => continue,
        };
        let Some(slug) = slug.map(str::trim).filter(|slug| !slug.is_empty()) else {
            continue;
        };
        if entries.iter().any(|entry| entry.slug == slug) {
            continue;
        }
        let name = record
            .and_then(|record| record.get("name"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .unwrap_or(slug);
        let capabilities = record
            .and_then(|record| record.get("capabilities"))
            .filter(|capabilities| {
                capabilities.is_object()
                    && serde_json::from_value::<ModelCapabilities>((*capabilities).clone()).is_ok()
            })
            .map(|capabilities| {
                let descriptors = capabilities
                    .get("optionDescriptors")
                    .cloned()
                    .unwrap_or_else(|| json!([]));
                json!({ "optionDescriptors": descriptors })
            });
        entries.push(CustomModel {
            slug: slug.to_owned(),
            name: name.to_owned(),
            capabilities,
        });
    }
    entries
}

/// `claudeProviderModels`: the built-in models, a custom entry of the same slug renaming one,
/// then the other custom models with the Ultracode toggle.
pub fn with_custom_models(built_in: Vec<Value>, custom: &[CustomModel]) -> Vec<Value> {
    if custom.is_empty() {
        return built_in;
    }
    let mut models: Vec<Value> = built_in
        .into_iter()
        .map(|mut model| {
            let renamed = custom
                .iter()
                .find(|entry| entry.name != entry.slug && model["slug"] == entry.slug.as_str());
            if let (Some(entry), Some(object)) = (renamed, model.as_object_mut()) {
                object.shift_remove("shortName");
                object.insert("name".into(), json!(entry.name));
            }
            model
        })
        .collect();
    for entry in custom {
        if models
            .iter()
            .any(|model| model["slug"] == entry.slug.as_str())
        {
            continue;
        }
        let capabilities = entry
            .capabilities
            .clone()
            .unwrap_or_else(|| json!({ "optionDescriptors": [] }));
        models.push(json!({
            "slug": entry.slug, "name": entry.name, "isCustom": true,
            "capabilities": with_ultracode_toggle(&capabilities),
        }));
    }
    models
}

impl ClaudeCatalog {
    /// Every model, whatever the Claude Code version.
    pub fn all_models(&self) -> Vec<Value> {
        self.models
            .iter()
            .map(|entry| entry.model.clone())
            .collect()
    }

    /// `resolveClaudeModelsForVersion`: a model with a version range needs a version inside it.
    pub fn models_for_version(&self, version: Option<&str>) -> Vec<Value> {
        self.models
            .iter()
            .filter(|entry| supported(entry, version))
            .map(|entry| entry.model.clone())
            .collect()
    }

    /// `resolveClaudeUpdateRequiredModels`: the current models `version` is too old for.
    pub fn update_required(&self, version: Option<&str>) -> Vec<Value> {
        let Some(version) = version else {
            return Vec::new();
        };
        self.models
            .iter()
            .filter(|entry| entry.model["isLegacy"] != true)
            .filter_map(|entry| {
                let min = entry.min_version.as_deref()?;
                (semver::compare(version, min) == Ordering::Less).then(|| {
                    let mut model =
                        json!({ "slug": entry.model["slug"], "name": entry.model["name"] });
                    if let Some(badge) = entry.model.get("badge") {
                        model["badge"] = badge.clone();
                    }
                    model["minVersion"] = json!(min);
                    model
                })
            })
            .collect()
    }

    /// `formatClaudeVersionUpgradeMessage` without an install channel: the model needing the
    /// lowest version `version` misses.
    pub fn upgrade_message(&self, version: Option<&str>) -> Option<String> {
        let (entry, min) = self
            .models
            .iter()
            .filter_map(|entry| Some((entry, entry.min_version.as_deref()?)))
            .filter(|(_, min)| {
                version.is_none_or(|version| semver::compare(version, min) == Ordering::Less)
            })
            .min_by(|(_, left), (_, right)| semver::compare(left, right))?;
        let label = version.map_or_else(|| "the installed version".to_owned(), |v| format!("v{v}"));
        let name = entry.model["name"].as_str().unwrap_or_default();
        Some(format!(
            "Claude Code {label} is too old for {name}. Upgrade to v{min} or newer to access it."
        ))
    }

    /// The catalog as the adapter reads it.
    pub fn adapter(&self) -> ModelCatalog {
        let models = self
            .models
            .iter()
            .map(|entry| json!({ "model": entry.model, "runtime": entry.runtime }))
            .collect();
        serde_json::from_value(json!({ "models": Value::Array(models) })).unwrap_or_default()
    }

    /// `scopeClaudeModelCatalog`: what the adapter reads for an instance. Custom slugs take
    /// the built-in aliases they shadow, and custom models with capabilities join the catalog.
    pub fn scoped(&self, custom: &[CustomModel]) -> ClaudeCatalog {
        if custom.is_empty() {
            return self.clone();
        }
        let shadowed = |alias: &Value| {
            alias.as_str().is_some_and(|alias| {
                custom
                    .iter()
                    .any(|entry| entry.slug.to_lowercase() == alias.to_lowercase())
            })
        };
        let mut models: Vec<CatalogEntry> = self
            .models
            .iter()
            .cloned()
            .map(|mut entry| {
                if let Some(aliases) = entry.model["aliases"].as_array_mut() {
                    aliases.retain(|alias| !shadowed(alias));
                }
                entry
            })
            .collect();
        for entry in custom {
            let Some(capabilities) = &entry.capabilities else {
                continue;
            };
            if self
                .models
                .iter()
                .any(|model| model.model["slug"] == entry.slug.as_str())
            {
                continue;
            }
            models.push(CatalogEntry {
                model: json!({
                    "slug": entry.slug, "name": entry.name, "isCustom": true,
                    "capabilities": with_ultracode_toggle(capabilities),
                }),
                runtime: json!({}),
                min_version: None,
                max_version_exclusive: None,
            });
        }
        ClaudeCatalog { models }
    }
}

/// `isVersionSupported`.
fn supported(entry: &CatalogEntry, version: Option<&str>) -> bool {
    if entry.min_version.is_none() && entry.max_version_exclusive.is_none() {
        return true;
    }
    let Some(version) = version else {
        return false;
    };
    if let Some(min) = &entry.min_version
        && semver::compare(version, min) == Ordering::Less
    {
        return false;
    }
    entry
        .max_version_exclusive
        .as_deref()
        .is_none_or(|max| semver::compare(version, max) == Ordering::Less)
}

fn model_id(value: &str) -> String {
    strip_context_window_suffix(value).to_lowercase()
}

/// What the CLI reported of its models beyond the catalog (`claudeReportedModels`).
pub struct Reported {
    pub models: Vec<Value>,
    /// Whether it reported a gateway model, so its list is complete.
    pub has_non_catalog_models: bool,
}

fn effort_label(id: &str) -> String {
    match id {
        "low" => "Low",
        "medium" => "Medium",
        "high" => "High",
        "xhigh" => "Extra High",
        "max" => "Max",
        other => other,
    }
    .to_owned()
}

/// `claudeReportedModels`: the models the CLI reports (`init.models`) that neither the catalog
/// nor the custom models name, and whether one is a gateway model.
pub fn reported_models(
    catalog: &ClaudeCatalog,
    custom: &[CustomModel],
    reported: Option<&[Value]>,
) -> Reported {
    let mut result = Reported {
        models: Vec::new(),
        has_non_catalog_models: false,
    };
    let Some(reported) = reported.filter(|reported| !reported.is_empty()) else {
        return result;
    };
    let catalog_ids: Vec<String> = catalog
        .models
        .iter()
        .flat_map(|entry| {
            let aliases = entry.model["aliases"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            std::iter::once(entry.model["slug"].clone()).chain(aliases)
        })
        .filter_map(|id| id.as_str().map(model_id))
        .collect();
    let custom_ids: Vec<String> = custom.iter().map(|entry| model_id(&entry.slug)).collect();
    let mut known: Vec<String> = catalog_ids.iter().chain(&custom_ids).cloned().collect();
    let has = |ids: &[String], id: &str| ids.iter().any(|known| known == id);
    for info in reported {
        let slug = info["value"].as_str().unwrap_or_default().trim();
        // `default` points at Claude Code's own default model.
        if slug.is_empty() || slug == "default" {
            continue;
        }
        let value_id = model_id(slug);
        let resolved_id = model_id(info["resolvedModel"].as_str().unwrap_or_default());
        let gateway_value = !has(&catalog_ids, &value_id);
        let gateway = if gateway_value {
            has(&custom_ids, &value_id) || !has(&catalog_ids, &resolved_id)
        } else {
            !resolved_id.is_empty()
                && (has(&custom_ids, &value_id) || has(&custom_ids, &resolved_id))
                && !has(&catalog_ids, &resolved_id)
                && !has(&catalog_ids, &strip_backend_decoration(&resolved_id))
        };
        if gateway && !FAMILY_ALIASES.contains(&value_id.as_str()) {
            result.has_non_catalog_models = true;
        }
        let ids: Vec<String> = [value_id, resolved_id]
            .into_iter()
            .filter(|id| !id.is_empty())
            .collect();
        if ids.iter().any(|id| has(&known, id)) {
            continue;
        }
        known.extend(ids);
        let efforts: Vec<&str> = if info["supportsEffort"] == true {
            info["supportedEffortLevels"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect()
        } else {
            Vec::new()
        };
        let descriptors = if efforts.is_empty() {
            json!([])
        } else {
            let mut options =
                vec![json!({ "id": "default", "label": "Default", "isDefault": true })];
            options.extend(
                efforts
                    .iter()
                    .map(|id| json!({ "id": id, "label": effort_label(id) })),
            );
            json!([{ "id": "effort", "label": "Reasoning", "type": "select", "options": options }])
        };
        let display = info["displayName"].as_str().unwrap_or_default().trim();
        result.models.push(json!({
            "slug": slug, "name": if display.is_empty() { slug } else { display },
            "isCustom": false, "capabilities": { "optionDescriptors": descriptors },
        }));
    }
    result
}

/// One settings source's effort caps (`ClaudeEffortCapSource`), its `modelSettings` keys as the
/// user wrote them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct EffortCaps {
    pub max: Option<String>,
    pub models: Vec<(String, String)>,
}

fn rank(level: Option<&str>) -> isize {
    level
        .and_then(|level| EFFORT_LEVELS.iter().position(|known| *known == level))
        .map_or(-1, |rank| rank as isize)
}

fn level(value: &Value) -> Option<String> {
    value
        .as_str()
        .filter(|level| EFFORT_LEVELS.contains(level))
        .map(str::to_owned)
}

fn caps_of(settings: &Value) -> Option<EffortCaps> {
    let settings = settings.as_object()?;
    let models: Vec<(String, String)> = settings
        .get("modelSettings")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter_map(|(model, settings)| Some((model.clone(), level(&settings["maxEffortLevel"])?)))
        .collect();
    let max = settings.get("maxEffortLevel").and_then(level);
    (max.is_some() || !models.is_empty()).then_some(EffortCaps { max, models })
}

/// `parseClaudeEffortCapSources`: each settings file's caps from what `getSettings` answered,
/// or the merged settings as one source for a CLI that reports only those.
pub fn effort_caps(settings: &Value) -> Option<Vec<EffortCaps>> {
    let sources: Vec<EffortCaps> = match settings["sources"].as_array() {
        Some(sources) => sources
            .iter()
            .filter_map(|source| caps_of(&source["settings"]))
            .collect(),
        None => caps_of(&settings["effective"]).into_iter().collect(),
    };
    (!sources.is_empty()).then_some(sources)
}

/// `resolveClaudeModelSettingsKey`: a family alias, `[1m]` aside, names the model with that
/// alias; any other key names the longest model id it holds.
fn settings_key_model(catalog: &ClaudeCatalog, key: &str) -> Option<String> {
    let lowered = key.trim().to_lowercase();
    let unsuffixed = lowered.strip_suffix("[1m]").unwrap_or(&lowered);
    let built_in = catalog
        .models
        .iter()
        .filter(|entry| entry.model["isCustom"] != true);
    if FAMILY_ALIASES.contains(&unsuffixed) {
        return built_in
            .filter(|entry| {
                entry.model["aliases"]
                    .as_array()
                    .is_some_and(|aliases| aliases.iter().any(|alias| alias == unsuffixed))
            })
            .find_map(|entry| entry.model["slug"].as_str().map(str::to_owned));
    }
    let mut found: Option<&str> = None;
    for entry in built_in {
        let Some(slug) = entry.model["slug"].as_str() else {
            continue;
        };
        if lowered.contains(slug) && slug.len() > found.map_or(0, str::len) {
            found = Some(slug);
        }
    }
    found.map(str::to_owned)
}

/// One source's top-level cap and its per-model caps by slug.
type SourceCaps<'a> = (Option<&'a str>, Vec<(String, String)>);

/// `capClaudeCatalogEffort`: Claude Code clamps efforts above a settings cap, so options above
/// it are relabelled, not removed, and stored selections stay valid. Per model the lowest cap
/// across sources applies, a model's own cap replacing its source's top-level one, and `max`
/// caps nothing.
pub fn cap_effort(
    catalog: &ClaudeCatalog,
    models: Vec<Value>,
    sources: &[EffortCaps],
) -> Vec<Value> {
    if sources.is_empty() {
        return models;
    }
    let resolved: Vec<SourceCaps> = sources
        .iter()
        .map(|source| {
            let mut levels: Vec<(String, String)> = Vec::new();
            for (key, level) in &source.models {
                let Some(slug) = settings_key_model(catalog, key) else {
                    continue;
                };
                match levels.iter_mut().find(|(known, _)| *known == slug) {
                    Some((_, current)) if rank(Some(level)) < rank(Some(current)) => {
                        *current = level.clone();
                    }
                    Some(_) => {}
                    None => levels.push((slug, level.clone())),
                }
            }
            (source.max.as_deref(), levels)
        })
        .collect();
    let adapter = catalog.adapter();
    models
        .into_iter()
        .map(|mut model| {
            if model["isCustom"] == true || model["capabilities"]["optionDescriptors"].is_null() {
                return model;
            }
            let slug = model["slug"].as_str().unwrap_or_default().to_owned();
            let mut cap: Option<&str> = None;
            for (max, levels) in &resolved {
                let level = levels
                    .iter()
                    .find(|(known, _)| *known == slug)
                    .map(|(_, level)| level.as_str())
                    .or(*max);
                if let Some(level) = level
                    && level != "max"
                    && (cap.is_none() || rank(Some(level)) < rank(cap))
                {
                    cap = Some(level);
                }
            }
            let Some(cap) = cap else { return model };
            if let Some(descriptors) = model["capabilities"]["optionDescriptors"].as_array_mut() {
                for descriptor in descriptors {
                    cap_descriptor(descriptor, rank(Some(cap)), &adapter, &slug);
                }
            }
            model
        })
        .collect()
}

fn cap_descriptor(descriptor: &mut Value, cap_rank: isize, adapter: &ModelCatalog, slug: &str) {
    if descriptor["id"] != "effort" || descriptor["type"] != "select" {
        return;
    }
    let Some(options) = descriptor["options"].as_array_mut() else {
        return;
    };
    let mut cap: Option<(isize, String)> = None;
    for option in options.iter() {
        let option_rank = rank(option["id"].as_str());
        if option_rank >= 0
            && option_rank <= cap_rank
            && option_rank > cap.as_ref().map_or(-1, |(rank, _)| *rank)
        {
            let label = option["label"].as_str().unwrap_or_default().to_owned();
            cap = Some((option_rank, label));
        }
    }
    let Some((cap_rank, cap_label)) = cap else {
        return;
    };
    for option in options.iter_mut() {
        let id_rank = rank(option["id"].as_str());
        let sent = adapter.normalize_effort(option["id"].as_str(), Some(slug));
        let sent_rank = rank(sent.as_deref());
        let shown = if id_rank >= 0 { id_rank } else { sent_rank };
        let runs = if sent_rank >= 0 { sent_rank } else { id_rank };
        if shown > cap_rank && runs > cap_rank {
            let label = option["label"].as_str().unwrap_or_default();
            option["label"] = json!(format!("{label} (capped to {cap_label})"));
        }
    }
}
