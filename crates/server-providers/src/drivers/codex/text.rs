//! What a Codex text generation runs with (`makeCodexTextGeneration` in the bridge's
//! `textGenerationLaunch.ts` and upstream's `CodexTextGeneration.ts`): the model the row lists
//! for the selection, and the `codex exec` launch `tern-server-text-generation` runs.

use std::collections::HashMap;

use serde_json::{Value, json};
use tern_server_codex::provider::launch;
use tern_server_codex::provider::models::family;
use tern_server_provider::model_options::ModelSelection;

/// `DEFAULT_TEXT_GENERATION_REASONING_EFFORT`.
const DEFAULT_EFFORT: &str = "low";

/// The model to run for `requested`: the listed one, a configured custom one, a listed one of
/// its family, the default, the first current one, the first one, or `requested` itself; and
/// whether it fell back to another model, whose options the selection's would not fit.
pub(super) fn choose_model(models: &[Value], custom: &[Value], requested: &str) -> (String, bool) {
    let slug = |model: &Value| model["slug"].as_str().map(str::to_owned);
    let listed: Vec<&Value> = models
        .iter()
        .filter(|model| model["isCustom"] != true)
        .collect();
    let requested_family = family(requested);
    let custom_slug = custom.iter().find_map(|entry| {
        let entry_slug = entry.as_str().or(entry["slug"].as_str())?.trim();
        (entry_slug == requested).then(|| entry_slug.to_owned())
    });
    let matched = models
        .iter()
        .find(|model| model["slug"] == requested)
        .and_then(slug)
        .or(custom_slug)
        .or_else(|| {
            listed
                .iter()
                .find(|model| {
                    family(model["slug"].as_str().unwrap_or_default()) == requested_family
                })
                .and_then(|model| slug(model))
        });
    let model = matched.clone().unwrap_or_else(|| {
        listed
            .iter()
            .find(|model| model["isDefault"] == true)
            .or_else(|| listed.iter().find(|model| model["isLegacy"] != true))
            .or_else(|| listed.first())
            .and_then(|model| slug(model))
            .unwrap_or_else(|| requested.to_owned())
    });
    let fell_back = matched.is_none() && model != requested;
    (model, fell_back)
}

/// What a launch is made of.
pub(super) struct Parts<'a> {
    pub binary: &'a str,
    /// The process environment: the originator, the instance's, and `CODEX_HOME`.
    pub env: HashMap<String, String>,
    pub mcp_list_args: Vec<String>,
    pub exec_args: Vec<String>,
    /// A managed run sends no service tier: subscription sharing has none.
    pub managed: bool,
}

/// The prepared request `TextGeneration::run_prepared` takes: `{driver, modelSelection, launch}`.
pub(super) fn prepared(
    selection: &Value,
    models: &[Value],
    custom: &[Value],
    parts: Parts<'_>,
) -> Value {
    let parsed = ModelSelection::from_value(selection).unwrap_or_default();
    let (model, fell_back) = choose_model(models, custom, &parsed.model);
    let effort = (!fell_back)
        .then(|| parsed.text_option("reasoningEffort"))
        .flatten()
        .unwrap_or(DEFAULT_EFFORT);
    let service_tier = (!fell_back && !parts.managed)
        .then(|| {
            parsed
                .text_option("serviceTier")
                .map(str::to_owned)
                .or_else(|| (parsed.flag_option("fastMode") == Some(true)).then(|| "fast".into()))
        })
        .flatten();
    json!({
        "driver": "codex",
        "modelSelection": selection,
        "launch": {
            "binary": if parts.binary.is_empty() { "codex" } else { parts.binary },
            "env": parts.env,
            "model": model,
            "reasoningEffort": effort,
            "serviceTier": service_tier,
            "mcpListLaunchArgs": parts.mcp_list_args,
            "execLaunchArgs": parts.exec_args,
        },
    })
}

/// A managed process's arguments as `codex exec` and `codex mcp list` take them: the provider's
/// `-c` settings without `app-server` and the app-server's own unload delay.
pub(super) fn managed_exec_args(app_server_args: &[String]) -> Vec<String> {
    let mut args = Vec::new();
    let mut index = 1;
    while index < app_server_args.len() {
        let arg = &app_server_args[index];
        if arg == "-c"
            && app_server_args.get(index + 1).map(String::as_str)
                == Some("thread_unload_delay_secs=0")
        {
            index += 2;
            continue;
        }
        args.push(arg.clone());
        index += 1;
    }
    args
}

/// The launch arguments of an existing instance, filtered for each command.
pub(super) fn existing_args(launch_args: &str) -> (Vec<String>, Vec<String>) {
    (
        launch::mcp_list_launch_args(launch_args),
        launch::exec_launch_args(launch_args),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn models() -> Vec<Value> {
        vec![
            json!({ "slug": "gpt-5.5", "isLegacy": true }),
            json!({ "slug": "gpt-6-astra", "isDefault": true }),
            json!({ "slug": "mine", "isCustom": true }),
        ]
    }

    #[test]
    fn a_model_the_account_cannot_run_falls_back_without_its_options() {
        assert_eq!(
            choose_model(&models(), &[], "gpt-5.5"),
            ("gpt-5.5".into(), false)
        );
        assert_eq!(
            choose_model(&models(), &[], "openai.gpt-6-astra"),
            ("gpt-6-astra".into(), false)
        );
        assert_eq!(
            choose_model(&[], &[json!("custom-x")], "custom-x"),
            ("custom-x".into(), false)
        );
        assert_eq!(
            choose_model(&models(), &[], "gpt-6-luna"),
            ("gpt-6-astra".into(), true)
        );
        let selection = json!({ "instanceId": "codex", "model": "gpt-6-luna",
            "options": [{ "id": "reasoningEffort", "value": "high" }, { "id": "fastMode", "value": true }] });
        let parts = Parts {
            binary: "",
            env: HashMap::new(),
            mcp_list_args: Vec::new(),
            exec_args: Vec::new(),
            managed: false,
        };
        let prepared = prepared(&selection, &models(), &[], parts);
        assert_eq!(prepared["launch"]["binary"], "codex");
        assert_eq!(prepared["launch"]["reasoningEffort"], "low");
        assert_eq!(prepared["launch"]["serviceTier"], Value::Null);
    }

    #[test]
    fn a_managed_run_keeps_the_token_sharing_settings_only() {
        let args: Vec<String> = [
            "app-server",
            "-c",
            "thread_unload_delay_secs=0",
            "-c",
            "model_provider=\"x\"",
        ]
        .map(String::from)
        .to_vec();
        assert_eq!(managed_exec_args(&args), ["-c", "model_provider=\"x\""]);
    }
}
