//! The models a Codex row lists (`CodexProvider.ts`): `model/list` mapped to the row's models and
//! their options, then the user's custom models, the preferred default, and what Codex's own
//! config chose for the service tier and the cyber access program.

use serde_json::{Map, Value, json};

/// Codex's newest models, preferred in this order as the default (`PREFERRED_DEFAULT_CODEX_MODELS`).
const PREFERRED_DEFAULTS: [&str; 3] = ["gpt-6-astra", "gpt-5.6-sol", "gpt-5.6-terra"];

/// `codexModelFamily`: `openai.gpt-…` is the same family as `gpt-…`.
pub fn family(slug: &str) -> String {
    match slug.strip_prefix("openai.") {
        Some(rest) if rest.starts_with("gpt-") => rest.to_owned(),
        _ => slug.to_owned(),
    }
}

/// `formatCodexModelName`: `gpt-5.6-sol` reads `GPT-5.6-Sol`.
pub fn format_name(name: &str) -> String {
    let mut formatted = String::with_capacity(name.len());
    let rest = if name.len() >= 3 && name[..3].eq_ignore_ascii_case("gpt") {
        formatted.push_str("GPT");
        &name[3..]
    } else {
        name
    };
    let mut chars = rest.chars().peekable();
    while let Some(c) = chars.next() {
        formatted.push(c);
        if c == '-'
            && let Some(next) = chars.peek().copied().filter(char::is_ascii_lowercase)
        {
            formatted.push(next.to_ascii_uppercase());
            chars.next();
        }
    }
    formatted
}

fn reasoning_label(effort: &str) -> String {
    match effort {
        "none" => "None",
        "minimal" => "Minimal",
        "low" => "Low",
        "medium" => "Medium",
        "high" => "High",
        "xhigh" => "Extra High",
        "max" => "Max",
        "ultra" => "Ultra",
        other => other,
    }
    .to_owned()
}

fn select(id: &str, label: &str, options: Vec<Value>, current: Option<&str>) -> Value {
    let mut descriptor = json!({ "id": id, "label": label, "type": "select", "options": options });
    if let Some(current) = current {
        descriptor["currentValue"] = json!(current);
    }
    descriptor
}

/// `mapCodexModelCapabilities`: a `model/list` entry's reasoning efforts, service tiers and
/// cyber access programs as the row's options.
pub fn capabilities(model: &Value) -> Value {
    let slug = model["model"].as_str().unwrap_or_default();
    let default_effort = if family(slug) == "gpt-6-astra" {
        Some("medium")
    } else {
        model["defaultReasoningEffort"].as_str()
    };
    let mut descriptors = Vec::new();
    let efforts: Vec<&str> = model["supportedReasoningEfforts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|effort| effort["reasoningEffort"].as_str())
        .collect();
    if !efforts.is_empty() {
        let options = efforts
            .iter()
            .map(|effort| {
                let mut option = json!({ "id": effort, "label": reasoning_label(effort) });
                if Some(*effort) == default_effort {
                    option["isDefault"] = json!(true);
                }
                option
            })
            .collect();
        let current = efforts
            .iter()
            .copied()
            .find(|effort| Some(*effort) == default_effort);
        descriptors.push(select("reasoningEffort", "Reasoning", options, current));
    }
    let mut tiers: Vec<(String, String, String)> = model["serviceTiers"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|tier| {
            (
                tier["id"].as_str().unwrap_or_default().to_owned(),
                tier["name"].as_str().unwrap_or_default().to_owned(),
                tier["description"].as_str().unwrap_or_default().to_owned(),
            )
        })
        .collect();
    if tiers.is_empty() {
        tiers = model["additionalSpeedTiers"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(|id| {
                let name = if id == "fast" { "Fast" } else { id };
                (id.to_owned(), name.to_owned(), String::new())
            })
            .collect();
    }
    if !tiers.is_empty() {
        let default_tier = model["defaultServiceTier"]
            .as_str()
            .filter(|default| tiers.iter().any(|(id, _, _)| id == default))
            .unwrap_or("default")
            .to_owned();
        let mut options = vec![json!({ "id": "default", "label": "Standard" })];
        if default_tier == "default" {
            options[0]["isDefault"] = json!(true);
        }
        for (id, name, description) in &tiers {
            let mut option = json!({ "id": id, "label": name });
            let description = if id == "ultrafast" {
                "Even faster, more expensive"
            } else {
                description
            };
            if !description.is_empty() {
                option["description"] = json!(description);
            }
            if *id == default_tier {
                option["isDefault"] = json!(true);
            }
            options.push(option);
        }
        descriptors.push(select(
            "serviceTier",
            "Service Tier",
            options,
            Some(&default_tier),
        ));
    }
    let programs: Vec<&str> = model["availableAccessPrograms"]["cyber"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    if !programs.is_empty() {
        let has_standard = programs.contains(&"standard");
        let default = if has_standard {
            "standard"
        } else {
            programs[0]
        };
        let listed: Vec<&str> = if has_standard {
            programs.clone()
        } else {
            std::iter::once("standard")
                .chain(programs.iter().copied())
                .collect()
        };
        let options = listed
            .iter()
            .map(|program| {
                let label = match *program {
                    "standard" => "Standard",
                    "daybreakBlue" => "Daybreak Blue",
                    "daybreakRed" => "Daybreak Red",
                    other => other,
                };
                let mut option = json!({ "id": program, "label": label });
                if *program == default {
                    option["isDefault"] = json!(true);
                }
                option
            })
            .collect();
        descriptors.push(select(
            "cyberAccessProgram",
            "Cyber Access",
            options,
            Some(default),
        ));
    }
    json!({ "optionDescriptors": descriptors })
}

/// `parseCodexModelListResponse`: one page of `model/list`, hidden models kept.
pub fn parse_model_list(response: &Value) -> Vec<Value> {
    response["data"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|model| {
            let mut listed = json!({
                "slug": model["model"],
                "name": format_name(model["displayName"].as_str().unwrap_or_default()),
                "isCustom": false,
            });
            if model["isDefault"] == true {
                listed["isDefault"] = json!(true);
            }
            listed["capabilities"] = capabilities(model);
            listed
        })
        .collect()
}

/// `readCustomModelEntries`: `(slug, name, capabilities)`, each slug once.
fn custom_entries(custom_models: &[Value]) -> Vec<(String, String, Value)> {
    let mut entries: Vec<(String, String, Value)> = Vec::new();
    for raw in custom_models {
        let (slug, name, capabilities) = match raw {
            Value::String(slug) => (Some(slug.as_str()), None, &Value::Null),
            Value::Object(_) => (
                raw["slug"].as_str(),
                raw["name"].as_str(),
                &raw["capabilities"],
            ),
            _ => continue,
        };
        let Some(slug) = slug.map(str::trim).filter(|slug| !slug.is_empty()) else {
            continue;
        };
        if entries.iter().any(|(seen, _, _)| seen == slug) {
            continue;
        }
        let name = name
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .unwrap_or(slug);
        let capabilities = match capabilities["optionDescriptors"].as_array() {
            Some(descriptors) => json!({ "optionDescriptors": descriptors }),
            None if capabilities.is_object() => json!({ "optionDescriptors": [] }),
            None => Value::Null,
        };
        entries.push((slug.to_owned(), name.to_owned(), capabilities));
    }
    entries
}

/// `appendCustomCodexModels` (`providerModelsFromSettings`): a custom entry renames the listed
/// model of its slug; the others are added, a bare slug borrowing the first listed model's
/// options.
pub fn append_custom(models: Vec<Value>, custom_models: &[Value]) -> Vec<Value> {
    let entries = custom_entries(custom_models);
    if entries.is_empty() {
        return models;
    }
    let fallback = models
        .iter()
        .map(|model| &model["capabilities"])
        .find(|capabilities| !capabilities.is_null())
        .cloned()
        .unwrap_or(Value::Null);
    let mut listed: Vec<Value> = models
        .into_iter()
        .map(|mut model| {
            let renamed = entries
                .iter()
                .find(|(slug, name, _)| model["slug"] == slug.as_str() && name != slug);
            if let (Some((_, name, _)), Some(object)) = (renamed, model.as_object_mut()) {
                object.shift_remove("shortName");
                object.insert("name".into(), json!(name));
            }
            model
        })
        .collect();
    for (slug, name, capabilities) in entries {
        if listed.iter().any(|model| model["slug"] == slug.as_str()) {
            continue;
        }
        let capabilities = if capabilities.is_null() {
            fallback.clone()
        } else {
            capabilities
        };
        listed.push(
            json!({ "slug": slug, "name": name, "isCustom": true, "capabilities": capabilities }),
        );
    }
    listed
}

fn is_custom(model: &Value) -> bool {
    model["isCustom"] == true
}

/// `applyPreferredCodexDefaultModel`: the newest preferred model Codex lists becomes the only
/// default; otherwise Codex's own stays.
pub fn apply_preferred_default(models: &mut [Value]) {
    let preferred = PREFERRED_DEFAULTS.iter().find_map(|preferred| {
        models
            .iter()
            .find(|model| {
                !is_custom(model)
                    && family(model["slug"].as_str().unwrap_or_default()) == *preferred
            })
            .and_then(|model| model["slug"].as_str())
            .map(str::to_owned)
    });
    let Some(preferred) = preferred else { return };
    for model in models.iter_mut() {
        if model["slug"] == preferred.as_str() {
            model["isDefault"] = json!(true);
        } else if let Some(object) = model.as_object_mut() {
            object.shift_remove("isDefault");
        }
    }
}

fn descriptors_mut(model: &mut Value) -> Option<&mut Vec<Value>> {
    model["capabilities"]["optionDescriptors"].as_array_mut()
}

/// `withConfiguredSelectDefault`: the option `pick` names becomes the descriptor's default.
fn configure_default(
    models: &mut [Value],
    descriptor_id: &str,
    pick: impl Fn(&[Value]) -> Option<String>,
) {
    for model in models.iter_mut() {
        if !model["capabilities"].is_object() {
            continue;
        }
        let Some(descriptors) = descriptors_mut(model) else {
            continue;
        };
        for descriptor in descriptors.iter_mut() {
            if descriptor["id"] != descriptor_id || descriptor["type"] != "select" {
                continue;
            }
            let options = descriptor["options"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            let Some(value) = pick(&options) else {
                continue;
            };
            descriptor["currentValue"] = json!(value);
            descriptor["options"] = Value::Array(
                options
                    .into_iter()
                    .map(|mut option| {
                        if let Some(object) = option.as_object_mut() {
                            object.shift_remove("isDefault");
                        }
                        if option["id"] == value.as_str() {
                            option["isDefault"] = json!(true);
                        }
                        option
                    })
                    .collect(),
            );
        }
    }
}

/// `applyConfiguredCodexServiceTier`: Codex's configured `service_tier` is the default (its
/// `fast` is the catalog's `priority`).
pub fn apply_configured_service_tier(models: &mut [Value], service_tier: Option<&str>) {
    let Some(tier) = service_tier.filter(|tier| !tier.is_empty()) else {
        return;
    };
    configure_default(models, "serviceTier", |options| {
        options
            .iter()
            .find(|option| option["id"] == tier || (tier == "fast" && option["id"] == "priority"))
            .and_then(|option| option["id"].as_str())
            .map(str::to_owned)
    });
}

/// `applyConfiguredCodexCyberAccess`: no program for custom models or an API key without them;
/// no default while Codex's config is unread; `daybreak = true` prefers Daybreak, Blue first.
pub fn apply_configured_cyber_access(
    models: &mut [Value],
    daybreak_enabled: Option<bool>,
    programs_unavailable: bool,
) {
    for model in models.iter_mut() {
        let custom = is_custom(model);
        if !model["capabilities"].is_object() {
            continue;
        }
        let Some(descriptors) = descriptors_mut(model) else {
            continue;
        };
        descriptors.retain(|descriptor| {
            descriptor["id"] != "cyberAccessProgram"
                || descriptor["type"] != "select"
                || !(custom || programs_unavailable)
        });
        if daybreak_enabled.is_some() {
            continue;
        }
        for descriptor in descriptors.iter_mut() {
            if descriptor["id"] != "cyberAccessProgram" || descriptor["type"] != "select" {
                continue;
            }
            if let Some(object) = descriptor.as_object_mut() {
                object.shift_remove("currentValue");
            }
            for option in descriptor["options"].as_array_mut().into_iter().flatten() {
                if let Some(object) = option.as_object_mut() {
                    object.shift_remove("isDefault");
                }
            }
        }
    }
    if daybreak_enabled != Some(true) {
        return;
    }
    configure_default(models, "cyberAccessProgram", |options| {
        ["daybreakBlue", "daybreakRed"]
            .iter()
            .find(|program| options.iter().any(|option| option["id"] == **program))
            .map(|program| (*program).to_owned())
    });
}

/// `chatGptModels`: the account's ChatGPT catalog (`GET /v1/models`), enriched with what the
/// pinned CLI reported. Only models shown in a list stay.
pub fn chatgpt_models(catalog: &Value, native: &[Value]) -> Option<Vec<Value>> {
    let entries = catalog["models"].as_array()?;
    let mut models = Vec::new();
    for entry in entries {
        let (Some(slug), Some(name), Some(visibility)) = (
            entry["slug"].as_str().filter(|slug| !slug.is_empty()),
            entry["display_name"]
                .as_str()
                .filter(|name| !name.is_empty()),
            entry["visibility"].as_str(),
        ) else {
            return None;
        };
        if visibility != "list" {
            continue;
        }
        let known = native.iter().find(|model| model["slug"] == slug);
        let mut model: Map<String, Value> = known
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let from_catalog = match (
            entry["default_reasoning_level"].as_str(),
            entry["supported_reasoning_levels"].as_array(),
        ) {
            (Some(default), Some(levels)) => Some(capabilities(&json!({
                "model": slug,
                "displayName": name,
                "defaultReasoningEffort": default,
                "supportedReasoningEfforts": levels
                    .iter()
                    .map(|level| json!({ "reasoningEffort": level["effort"] }))
                    .collect::<Vec<_>>(),
            }))),
            _ => None,
        };
        let capabilities = known
            .map(|model| &model["capabilities"])
            .filter(|capabilities| !capabilities.is_null())
            .cloned()
            .or(from_catalog)
            .unwrap_or(Value::Null);
        model.insert("capabilities".into(), capabilities);
        model.insert("slug".into(), json!(slug));
        model.insert("name".into(), json!(name));
        model.insert("isCustom".into(), json!(false));
        models.push(Value::Object(model));
    }
    Some(models)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listed() -> Vec<Value> {
        parse_model_list(&json!({ "data": [
            { "model": "gpt-5.6-sol", "displayName": "gpt-5.6-sol", "isDefault": true,
              "defaultReasoningEffort": "high",
              "supportedReasoningEfforts": [{ "reasoningEffort": "low" }, { "reasoningEffort": "high" }],
              "additionalSpeedTiers": ["fast"],
              "availableAccessPrograms": { "cyber": ["daybreakBlue", "daybreakRed"] } },
            { "model": "openai.gpt-6-astra", "displayName": "gpt-6-astra",
              "defaultReasoningEffort": "high",
              "supportedReasoningEfforts": [{ "reasoningEffort": "medium" }, { "reasoningEffort": "xhigh" }],
              "serviceTiers": [{ "id": "priority", "name": "Fast", "description": "" },
                               { "id": "ultrafast", "name": "Ultrafast", "description": "x" }],
              "defaultServiceTier": "ultrafast" },
        ] }))
    }

    #[test]
    fn a_listed_model_reads_with_its_options_and_defaults() {
        let models = listed();
        assert_eq!(models[0]["name"], "GPT-5.6-Sol");
        let sol = &models[0]["capabilities"]["optionDescriptors"];
        assert_eq!(sol[0]["currentValue"], "high");
        assert_eq!(
            sol[1]["options"][0],
            json!({ "id": "default", "label": "Standard", "isDefault": true })
        );
        assert_eq!(
            sol[1]["options"][1],
            json!({ "id": "fast", "label": "Fast" })
        );
        // Standard stays offered as an opt-out; Codex's first program is the default.
        assert_eq!(
            sol[2]["options"][0],
            json!({ "id": "standard", "label": "Standard" })
        );
        assert_eq!(sol[2]["currentValue"], "daybreakBlue");
        // gpt-6-astra reasons at medium by default, whatever Codex says.
        let astra = &models[1]["capabilities"]["optionDescriptors"];
        assert_eq!(astra[0]["currentValue"], "medium");
        assert_eq!(astra[0]["options"][1]["label"], "Extra High");
        assert_eq!(astra[1]["currentValue"], "ultrafast");
        assert_eq!(
            astra[1]["options"][2]["description"],
            "Even faster, more expensive"
        );
    }

    #[test]
    fn the_preferred_model_and_codexs_config_set_the_defaults() {
        let mut models = append_custom(
            listed(),
            &[
                json!("mine"),
                json!({ "slug": "gpt-5.6-sol", "name": "Sol" }),
            ],
        );
        assert_eq!(models[0]["name"], "Sol");
        assert_eq!(models[2]["isCustom"], true);
        assert_eq!(models[2]["capabilities"], models[0]["capabilities"]);
        apply_preferred_default(&mut models);
        assert!(models[0].get("isDefault").is_none());
        assert_eq!(models[1]["isDefault"], true);

        apply_configured_service_tier(&mut models, Some("fast"));
        assert_eq!(
            models[1]["capabilities"]["optionDescriptors"][1]["currentValue"],
            "priority"
        );

        let mut unread = models.clone();
        apply_configured_cyber_access(&mut unread, None, false);
        let program = &unread[0]["capabilities"]["optionDescriptors"][2];
        assert!(program.get("currentValue").is_none());
        // The custom model borrowed sol's options but never offers a program.
        assert_eq!(
            unread[2]["capabilities"]["optionDescriptors"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        apply_configured_cyber_access(&mut models, Some(true), false);
        assert_eq!(
            models[0]["capabilities"]["optionDescriptors"][2]["currentValue"],
            "daybreakBlue"
        );
        let mut api_key = listed();
        apply_configured_cyber_access(&mut api_key, Some(false), true);
        assert_eq!(
            api_key[0]["capabilities"]["optionDescriptors"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
    }

    #[test]
    fn the_chatgpt_catalog_lists_what_the_account_shows_with_the_clis_options() {
        let native = listed();
        let catalog = json!({ "models": [
            { "slug": "gpt-5.6-sol", "display_name": "GPT-5.6 Sol", "visibility": "list" },
            { "slug": "gpt-7", "display_name": "GPT-7", "visibility": "list",
              "default_reasoning_level": "low",
              "supported_reasoning_levels": [{ "effort": "low" }] },
            { "slug": "hidden", "display_name": "Hidden", "visibility": "hide" },
        ] });
        let models = chatgpt_models(&catalog, &native).unwrap();
        assert_eq!(models.len(), 2);
        assert_eq!(models[0]["name"], "GPT-5.6 Sol");
        assert_eq!(models[0]["isDefault"], true);
        assert_eq!(models[0]["capabilities"], native[0]["capabilities"]);
        assert_eq!(
            models[1]["capabilities"]["optionDescriptors"][0]["currentValue"],
            "low"
        );
        assert_eq!(
            chatgpt_models(&json!({ "models": [{ "slug": "x" }] }), &native),
            None
        );
    }
}
