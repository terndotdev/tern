//! Which instance writes a text, as upstream's `TextGeneration.generate` chooses it from the
//! provider snapshots: the selection stays unless its instance is off, cannot generate text,
//! failed to install or sign in, or used up its limits for the model, and then another instance
//! takes it (`fallbackTextGenerationModelSelection`), or another model of the same instance when
//! none can.

use serde_json::Value;
use tern_server_store::settings::{
    fallback_text_generation_selection, project_provider_instance_enabled,
};

/// The drivers whose text generation tern runs. An instance of another driver (a local ACP
/// agent, or one of the dropped drivers) counts as one that cannot generate text, so its
/// requests go to an instance that can.
pub(crate) const RUNNABLE_DRIVERS: [&str; 3] = ["claudeAgent", "codex", "antigravity"];

pub(crate) const NO_PROVIDER: &str = "No text generation provider is available. Enable a provider that can generate text in Settings → Providers.";
/// tern does not run text generators (`settings.textGenerators`, model APIs upstream reaches over
/// HTTP): tern's client cannot set one up. A selection naming one is routed like one whose
/// provider cannot run, and this is the error when no provider can take it.
pub(crate) const NO_TEXT_GENERATORS: &str =
    "tern does not run text generators. Pick a provider's model for text generation in Settings.";

/// `isProviderTextGenerationCapable`, for a driver tern runs text generation for.
fn capable(provider: &Value) -> bool {
    provider["supportsTextGeneration"] != false
        && RUNNABLE_DRIVERS.contains(&provider["driver"].as_str().unwrap_or_default())
}

/// Whether the snapshot lists `model` as one that cannot generate text.
fn model_refuses(provider: &Value, model: &str) -> bool {
    provider["models"]
        .as_array()
        .and_then(|models| models.iter().find(|candidate| candidate["slug"] == model))
        .is_some_and(|candidate| candidate["supportsTextGeneration"] == false)
}

fn installed(provider: &Value) -> bool {
    provider["installed"].as_bool().unwrap_or(false)
}

/// `exhaustedUsageWindow` for a model: a window at 100% that covers the model and has not reset.
/// Codex's credit cap counts only for a plan without plan windows. The rules of the dropped
/// drivers (Cursor, OpenCode) are left out, since tern runs no text generation of theirs.
pub(crate) fn exhausted(provider: Option<&Value>, now_ms: i64, model: &str) -> bool {
    let Some(windows) = provider.and_then(|provider| provider["usageLimits"]["windows"].as_array())
    else {
        return false;
    };
    let covers = |window: &Value, key: &str, wanted: &str| {
        window[key]
            .as_array()
            .is_none_or(|ids| ids.iter().any(|id| id == wanted))
    };
    let provider_id = model.split('/').next().unwrap_or_default();
    let mut exhausted = windows.iter().filter(|window| {
        window["usedPercent"].as_f64().unwrap_or(0.0) >= 100.0
            && covers(window, "modelIds", model)
            && covers(window, "providerIds", provider_id)
            && window["resetsAt"]
                .as_str()
                .filter(|resets| !resets.is_empty())
                .and_then(tern_server_wire::time::parse_millis)
                .is_none_or(|resets| resets > now_ms)
    });
    if provider.is_some_and(|provider| provider["driver"] == "codex") {
        let plan_windows = windows
            .iter()
            .any(|window| window["id"] == "primary" || window["id"] == "secondary");
        return exhausted.any(|window| window["id"] != "individual" || !plan_windows);
    }
    exhausted.next().is_some()
}

/// The selection that runs `selection` for `project_id`, or the detail of why none can: the
/// routing half of `TextGeneration.generate` for every operation tern runs.
pub(crate) fn choose(
    selection: &Value,
    project_id: Option<&str>,
    settings: &Value,
    snapshots: &[Value],
    now_ms: i64,
) -> Result<Value, &'static str> {
    let selected_id = selection["instanceId"].as_str().unwrap_or_default();
    let selected_model = selection["model"].as_str().unwrap_or_default();
    let generator = settings["textGenerators"].get(selected_id).is_some();
    let selected = snapshots
        .iter()
        .find(|provider| provider["instanceId"] == selected_id);
    let selected_disabled = selected.is_some_and(|provider| provider["enabled"] == false);
    // Only a failed probe counts: a pending one is also not installed yet.
    let unusable = generator
        || selected_disabled
        || selected.is_some_and(|provider| {
            provider["enabled"] == true
                && (!capable(provider)
                    || model_refuses(provider, selected_model)
                    || (provider["status"] == "error"
                        && (!installed(provider)
                            || provider["auth"]["status"] == "unauthenticated")))
        });
    let mut chosen = selection.clone();
    if unusable || exhausted(selected, now_ms, selected_model) {
        let fallback_where = |same_instance: bool| {
            let qualifies = |instance_id: &str, _driver: &str, model: &str| {
                let Some(provider) = snapshots
                    .iter()
                    .find(|candidate| candidate["instanceId"] == instance_id)
                else {
                    return false;
                };
                (if same_instance {
                    model != selected_model
                } else {
                    instance_id != selected_id
                }) && provider["enabled"] == true
                    && project_provider_instance_enabled(settings, project_id, instance_id)
                    && installed(provider)
                    && provider["auth"]["status"] != "unauthenticated"
                    && provider["status"] != "error"
                    && provider["availability"] != "unavailable"
                    && capable(provider)
                    && !model_refuses(provider, model)
                    && !exhausted(Some(provider), now_ms, model)
            };
            fallback_text_generation_selection(
                &settings["providerInstances"],
                &settings["defaultModelSelection"],
                &qualifies,
            )
        };
        // Another instance first; the rejected instance's other models only when none qualifies.
        if let Some(fallback) = fallback_where(false).or_else(|| fallback_where(true)) {
            chosen = fallback;
        }
    }
    let still_selected = chosen["instanceId"] == selected_id;
    if generator && still_selected {
        return Err(NO_TEXT_GENERATORS);
    }
    if selected_disabled && still_selected {
        return Err(NO_PROVIDER);
    }
    // Nothing else could take a request for an instance tern cannot run.
    if still_selected && selected.is_some_and(|provider| !capable(provider)) {
        return Err(NO_PROVIDER);
    }
    Ok(chosen)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn ready(instance: &str, driver: &str) -> Value {
        json!({
            "instanceId": instance,
            "driver": driver,
            "enabled": true,
            "installed": true,
            "status": "ready",
            "auth": { "status": "authenticated" },
            "models": [],
        })
    }

    fn settings() -> Value {
        json!({
            "providerInstances": {},
            "defaultModelSelection": null,
            "textGenerators": {},
        })
    }

    fn select(instance: &str, model: &str) -> Value {
        json!({ "instanceId": instance, "model": model })
    }

    #[test]
    fn a_usable_selection_stays() {
        let snapshots = [ready("codex", "codex"), ready("claudeAgent", "claudeAgent")];
        let chosen = choose(
            &select("claudeAgent", "m"),
            None,
            &settings(),
            &snapshots,
            0,
        );
        assert_eq!(chosen, Ok(select("claudeAgent", "m")));
    }

    #[test]
    fn an_instance_tern_cannot_run_falls_back_or_fails() {
        let local = ready("acpRegistry", "acpRegistry");
        let snapshots = [local.clone(), ready("claudeAgent", "claudeAgent")];
        let chosen = choose(
            &select("acpRegistry", "m"),
            None,
            &settings(),
            &snapshots,
            0,
        );
        assert_eq!(chosen.unwrap()["instanceId"], "claudeAgent");
        let chosen = choose(&select("acpRegistry", "m"), None, &settings(), &[local], 0);
        assert_eq!(chosen, Err(NO_PROVIDER));
    }

    #[test]
    fn a_text_generator_falls_back_or_fails_with_tern_s_error() {
        let mut settings = settings();
        settings["textGenerators"] = json!({ "api": { "kind": "openai", "enabled": true } });
        let snapshots = [ready("codex", "codex")];
        let chosen = choose(&select("api", "gpt"), None, &settings, &snapshots, 0);
        assert_eq!(chosen.unwrap()["instanceId"], "codex");
        let chosen = choose(&select("api", "gpt"), None, &settings, &[], 0);
        assert_eq!(chosen, Err(NO_TEXT_GENERATORS));
    }

    #[test]
    fn another_instance_wins_before_another_model_of_the_same() {
        let mut codex = ready("codex", "codex");
        codex["usageLimits"] = json!({ "windows": [
            { "id": "primary", "usedPercent": 100, "modelIds": ["gpt-a"] },
        ]});
        let mut off = ready("claudeAgent", "claudeAgent");
        off["enabled"] = json!(false);
        // Claude is off, so Codex's other model takes the request.
        let chosen = choose(
            &select("codex", "gpt-a"),
            None,
            &settings(),
            &[codex.clone(), off],
            0,
        );
        assert_eq!(chosen.unwrap()["instanceId"], "codex");
        let claude = ready("claudeAgent", "claudeAgent");
        let chosen = choose(
            &select("codex", "gpt-a"),
            None,
            &settings(),
            &[codex, claude],
            0,
        );
        assert_eq!(chosen.unwrap()["instanceId"], "claudeAgent");
    }

    #[test]
    fn a_turned_off_selection_without_fallback_fails() {
        let mut off = ready("claudeAgent", "claudeAgent");
        off["enabled"] = json!(false);
        let chosen = choose(&select("claudeAgent", "m"), None, &settings(), &[off], 0);
        assert_eq!(chosen, Err(NO_PROVIDER));
    }

    #[test]
    fn a_project_that_turns_an_instance_off_skips_it() {
        let mut settings = settings();
        settings["projectSettingsOverrides"] =
            json!({ "p": { "providerInstances": { "codex": { "enabled": false } } } });
        let mut failed = ready("claudeAgent", "claudeAgent");
        failed["status"] = json!("error");
        failed["installed"] = json!(false);
        let snapshots = [failed, ready("codex", "codex")];
        let chosen = choose(
            &select("claudeAgent", "m"),
            Some("p"),
            &settings,
            &snapshots,
            0,
        );
        // No other instance qualifies for the project, nor another Claude model.
        assert_eq!(chosen, Ok(select("claudeAgent", "m")));
        let chosen = choose(&select("claudeAgent", "m"), None, &settings, &snapshots, 0);
        assert_eq!(chosen.unwrap()["instanceId"], "codex");
    }
}
