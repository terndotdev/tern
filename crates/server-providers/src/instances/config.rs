//! Which instances the settings ask for (`deriveProviderInstanceConfigMap` in
//! `ProviderInstanceRegistryHydration.ts`), and the snapshot of one that cannot run
//! (`unavailableProviderSnapshot.ts`).

use serde_json::{Map, Value, json};

/// The drivers upstream lists that run without a setting saying so. The other drivers are off
/// until an instance turns them on.
const ENABLED_BY_DEFAULT: [&str; 3] = ["codex", "claudeAgent", "acpRegistry"];

/// The instances to run, in order: the settings' own, then a default instance of each driver in
/// `defaults` the settings leave out, and any instance a project turns on though it is off
/// machine-wide (a project's threads can still run on it).
pub fn instances(settings: &Value, defaults: &[&str]) -> Vec<(String, Value)> {
    let mut merged: Vec<(String, Value)> = settings["providerInstances"]
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(_, entry)| entry.is_object())
        .map(|(id, entry)| (id.clone(), entry.clone()))
        .collect();
    for driver in defaults {
        if !merged.iter().any(|(id, _)| id == driver) {
            merged.push(((*driver).to_owned(), json!({ "driver": driver })));
        }
    }
    for overrides in settings["projectSettingsOverrides"]
        .as_object()
        .into_iter()
        .flat_map(Map::values)
    {
        for (id, project) in overrides["providerInstances"]
            .as_object()
            .into_iter()
            .flatten()
        {
            if project["enabled"] != true {
                continue;
            }
            let Some((_, entry)) = merged.iter_mut().find(|(known, _)| known == id) else {
                continue;
            };
            if enabled(entry) {
                continue;
            }
            entry["enabled"] = json!(true);
            if config_enabled(&entry["config"]) == Some(false) {
                entry["config"]["enabled"] = json!(true);
            }
        }
    }
    merged
}

/// `providerInstanceConfigEnabledFlag`.
fn config_enabled(config: &Value) -> Option<bool> {
    config.as_object()?.get("enabled")?.as_bool()
}

/// `resolveProviderInstanceEnabled`: off when the entry or its config says so, else what they
/// say, else the driver's default.
pub fn enabled(entry: &Value) -> bool {
    let config = config_enabled(&entry["config"]);
    if entry["enabled"] == false || config == Some(false) {
        return false;
    }
    entry["enabled"].as_bool().or(config).unwrap_or_else(|| {
        ENABLED_BY_DEFAULT.contains(&entry["driver"].as_str().unwrap_or_default())
    })
}

/// Whether two entries differ only in how they show (name, color) and the usage access, which
/// an instance takes without being built again (`runtimeEqual`).
pub fn runtime_equal(left: &Value, right: &Value) -> bool {
    let strip = |entry: &Value| {
        let mut entry = entry.clone();
        if let Some(entry) = entry.as_object_mut() {
            for key in ["displayName", "accentColor", "usageAccess"] {
                entry.shift_remove(key);
            }
        }
        entry
    };
    strip(left) == strip(right)
}

/// The names of the secrets an entry reads from a secret provider: environment variables whose
/// value is a reference, then config fields holding one.
pub fn secret_references(entry: &Value) -> Vec<String> {
    let mut names: Vec<String> = entry["environment"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|variable| is_reference(&variable["secret"]) || is_reference(&variable["value"]))
        .filter_map(|variable| variable["name"].as_str().map(str::to_owned))
        .collect();
    for (key, value) in entry["config"].as_object().into_iter().flatten() {
        if is_reference(value) {
            names.push(key.clone());
        }
    }
    names
}

fn is_reference(value: &Value) -> bool {
    value["provider"].is_string() && value["reference"].is_string()
}

/// `buildUnavailableProviderSnapshot`: an instance that cannot run, listed off with `reason`.
pub fn unavailable(id: &str, entry: &Value, reason: &str, checked_at: &str) -> Value {
    let display_name = entry["displayName"]
        .as_str()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .or(entry["driver"].as_str())
        .unwrap_or_default();
    let mut snapshot = json!({
        "displayName": display_name,
        "enabled": false,
        "installed": false,
        "version": null,
        "status": "disabled",
        "auth": { "status": "unknown" },
        "checkedAt": checked_at,
        "message": reason,
        "models": [],
        "slashCommands": [],
        "skills": [],
        "instanceId": id,
    });
    if let Some(color) = entry["accentColor"]
        .as_str()
        .filter(|color| !color.is_empty())
    {
        snapshot["accentColor"] = json!(color);
    }
    snapshot["driver"] = entry["driver"].clone();
    snapshot["availability"] = json!("unavailable");
    snapshot["unavailableReason"] = json!(reason);
    snapshot
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_follow_the_settings_and_a_project_turns_an_instance_on() {
        let settings = json!({
            "providerInstances": {
                "work": { "driver": "claudeAgent", "enabled": false },
                "codex": { "driver": "codex", "config": { "binaryPath": "/x" } },
            },
            "projectSettingsOverrides": {
                "p1": { "providerInstances": { "work": { "enabled": true } } },
            },
        });
        let instances = instances(&settings, &["codex", "claudeAgent", "antigravity"]);
        let ids: Vec<&str> = instances.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(ids, ["work", "codex", "claudeAgent", "antigravity"]);
        assert_eq!(instances[0].1["enabled"], true);
        assert!(!enabled(&instances[3].1));
        assert!(enabled(&instances[2].1));
    }

    #[test]
    fn only_presentation_and_usage_access_change_without_a_rebuild() {
        let entry = json!({ "driver": "codex", "displayName": "A", "config": {} });
        let renamed = json!({ "driver": "codex", "displayName": "B", "usageAccess": "allowed", "config": {} });
        assert!(runtime_equal(&entry, &renamed));
        let reconfigured = json!({ "driver": "codex", "config": { "binaryPath": "/x" } });
        assert!(!runtime_equal(&entry, &reconfigured));
    }

    #[test]
    fn an_unavailable_instance_is_listed_off_with_its_reason() {
        let entry = json!({ "driver": "cursor", "accentColor": "#123456" });
        let snapshot = unavailable("cursor", &entry, "Not here.", "t");
        assert_eq!(snapshot["displayName"], "cursor");
        assert_eq!(snapshot["status"], "disabled");
        assert_eq!(snapshot["availability"], "unavailable");
        assert_eq!(snapshot["unavailableReason"], "Not here.");
        assert_eq!(snapshot["accentColor"], "#123456");
    }
}
