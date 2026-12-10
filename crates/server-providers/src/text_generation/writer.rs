//! The source control writer's model, which writes a request that names none (a launch's branch
//! name, a commit message, a pull request's text): the project's settings as
//! `resolveProjectSettings` resolves them, then `resolveSourceControlWriterModelSelection`.

use serde_json::Value;
use tern_server_store::settings::{
    fallback_text_generation_selection, project_provider_instance_enabled,
    text_generation_selection_enabled,
};

/// The model selections a project can set for itself, as `resolveProjectSettings` takes them.
const PROJECT_SELECTIONS: [&str; 3] = [
    "textGenerationModelSelection",
    "defaultModelSelection",
    "sourceControlWriterModelSelection",
];

/// The source control writer's model for `project_id`, as upstream's `generateBranchNameFor`
/// resolves it: the writer's own model while what it names is on and can generate text, else the
/// text generation model.
pub(crate) fn writer_selection(
    settings: &Value,
    providers: &[Value],
    project_id: Option<&str>,
) -> Value {
    let resolved = project_selections(settings, project_id);
    let writer = &resolved["sourceControlWriterModelSelection"];
    let fallback = || resolved["textGenerationModelSelection"].clone();
    let Some(instance_id) = writer["instanceId"].as_str() else {
        return fallback();
    };
    if text_generation_selection_enabled(settings, project_id, instance_id)
        && target_usable(settings, providers, instance_id)
    {
        writer.clone()
    } else {
        fallback()
    }
}

/// `isTextGenerationTargetUsable` with the snapshots: a text generator, or an instance that is
/// on, available and can generate text.
fn target_usable(settings: &Value, providers: &[Value], instance_id: &str) -> bool {
    if settings["textGenerators"].get(instance_id).is_some() {
        return true;
    }
    providers
        .iter()
        .find(|provider| provider["instanceId"] == instance_id)
        .is_some_and(|provider| {
            provider["enabled"] == true
                && provider["availability"] != "unavailable"
                && provider["supportsTextGeneration"] != false
        })
}

/// The model selections of `settings` with `project_id`'s overrides applied as
/// `resolveProjectOverrides` applies them: a project's selection counts only while what it names
/// is on, and a hidden default model only when it is a custom one. A text generation model whose
/// provider is off gives way to the first one that is on.
fn project_selections(settings: &Value, project_id: Option<&str>) -> Value {
    let mut effective = serde_json::Map::new();
    for key in PROJECT_SELECTIONS {
        effective.insert(key.to_owned(), settings[key].clone());
    }
    let overrides = project_id.and_then(|project| {
        settings["projectSettingsOverrides"][project]
            .as_object()
            .filter(|overrides| !overrides.is_empty())
    });
    let Some(overrides) = overrides else {
        return Value::Object(effective);
    };
    for key in PROJECT_SELECTIONS {
        let Some(value) = overrides.get(key) else {
            continue;
        };
        if let Some(instance_id) = value["instanceId"].as_str() {
            let enabled = match key {
                "textGenerationModelSelection" => {
                    text_generation_selection_enabled(settings, project_id, instance_id)
                }
                "defaultModelSelection" => {
                    project_provider_instance_enabled(settings, project_id, instance_id)
                        && !hidden(settings, instance_id, value["model"].as_str())
                }
                _ => true,
            };
            if !enabled {
                continue;
            }
        } else if key == "textGenerationModelSelection" {
            // A project cannot clear the text generation model.
            continue;
        }
        effective.insert(key.to_owned(), value.clone());
    }
    let text_generation = effective["textGenerationModelSelection"]["instanceId"]
        .as_str()
        .unwrap_or_default();
    if !text_generation_selection_enabled(settings, project_id, text_generation) {
        let enabled = |instance_id: &str, _driver: &str, _model: &str| {
            project_provider_instance_enabled(settings, project_id, instance_id)
        };
        if let Some(fallback) = fallback_text_generation_selection(
            &settings["providerInstances"],
            &effective["defaultModelSelection"],
            &enabled,
        ) {
            effective.insert("textGenerationModelSelection".to_owned(), fallback);
        }
    }
    Value::Object(effective)
}

/// A model the instance's preferences hide, unless it is one of its custom models, which stay
/// visible.
fn hidden(settings: &Value, instance_id: &str, model: Option<&str>) -> bool {
    let Some(model) = model else {
        return false;
    };
    let hidden = settings["providerModelPreferences"][instance_id]["hiddenModels"]
        .as_array()
        .is_some_and(|models| models.iter().any(|hidden| hidden == model));
    let custom = settings["providerInstances"][instance_id]["config"]["customModels"]
        .as_array()
        .is_some_and(|models| {
            models.iter().any(|entry| {
                entry
                    .as_str()
                    .or_else(|| entry["slug"].as_str())
                    .map(str::trim)
                    == Some(model)
            })
        });
    hidden && !custom
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn provider(instance: &str, supports: bool) -> Value {
        json!({ "instanceId": instance, "enabled": true, "supportsTextGeneration": supports })
    }

    #[test]
    fn the_writer_s_model_wins_while_it_can_write() {
        let settings = json!({
            "textGenerationModelSelection": { "instanceId": "codex", "model": "gpt" },
            "sourceControlWriterModelSelection": { "instanceId": "claudeAgent", "model": "haiku" },
            "providerInstances": {},
            "textGenerators": {},
        });
        let both = [provider("codex", true), provider("claudeAgent", true)];
        assert_eq!(
            writer_selection(&settings, &both, None)["instanceId"],
            "claudeAgent"
        );
        let unable = [provider("codex", true), provider("claudeAgent", false)];
        assert_eq!(
            writer_selection(&settings, &unable, None)["instanceId"],
            "codex"
        );
    }

    #[test]
    fn a_project_s_writer_and_text_model_apply_while_on() {
        let settings = json!({
            "textGenerationModelSelection": { "instanceId": "codex", "model": "gpt" },
            "sourceControlWriterModelSelection": null,
            "providerInstances": { "off": { "driver": "claudeAgent", "enabled": false, "config": {} } },
            "textGenerators": {},
            "projectSettingsOverrides": {
                "p1": { "sourceControlWriterModelSelection": { "instanceId": "claudeAgent", "model": "m" } },
                "p2": { "textGenerationModelSelection": { "instanceId": "off", "model": "m" } },
            },
        });
        let providers = [provider("codex", true), provider("claudeAgent", true)];
        assert_eq!(
            writer_selection(&settings, &providers, Some("p1"))["instanceId"],
            "claudeAgent"
        );
        assert_eq!(
            writer_selection(&settings, &providers, Some("p2"))["instanceId"],
            "codex"
        );
        assert_eq!(
            writer_selection(&settings, &providers, None)["instanceId"],
            "codex"
        );
    }
}
