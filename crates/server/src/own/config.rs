//! `subscribeServerConfig` in own mode: the config snapshot, then a
//! `settingsUpdated` item for each settings change.
//!
//! The snapshot holds the fields upstream's `ServerConfig` requires, with
//! what own mode knows. Providers are the ones the provider registry reported
//! last (`providers`), and a `providerStatuses` item follows each change of
//! them, as upstream's does; the keybindings are upstream's defaults, since
//! own mode does not read `keybindings.json` yet; the editors are the ones
//! this machine can open files in (`editors`); and no capability flag is
//! advertised for a feature own mode does not serve. The environment and auth
//! descriptors are own mode's (`environment`), once it listens.
//! `scratchWorkspaceRoot`, the No project's folder, is there only when threads
//! can start without a project (`Projects::offered_scratch_root`), so its absence
//! tells a client to offer no way to.

use std::path::Path;

use serde_json::{Value, json};

use super::Own;

const KEYBINDINGS: &str = include_str!("baseline/keybindings-defaults.json");

/// The snapshot, with `scratch` for the No project's folder.
pub fn snapshot(own: &Own, scratch: Option<&Path>) -> serde_json::Result<Value> {
    snapshot_with_keybindings(own, scratch, KEYBINDINGS)
}

fn snapshot_with_keybindings(
    own: &Own,
    scratch: Option<&Path>,
    source: &str,
) -> serde_json::Result<Value> {
    let keybindings: Value = serde_json::from_str(source)?;
    let state = own.state_dir();
    let mut config = json!({
        "cwd": own.cwd,
        "keybindingsConfigPath": state.join("keybindings.json"),
        "keybindings": keybindings["keybindings"],
        "issues": keybindings["issues"],
        "providers": own.providers.current(),
        "observability": {
            "logsDirectoryPath": state.join("logs"),
            "localTracingEnabled": false,
            "otlpTracesEnabled": false,
            "otlpMetricsEnabled": false,
            "otlpLogsEnabled": false,
        },
        "settings": own.settings.for_client(&own.settings.current()),
    });
    if let (Some(config), Value::Object(editors)) = (
        config.as_object_mut(),
        super::editors::config(&super::editors::Host::current()),
    ) {
        config.extend(editors);
    }
    if let Some(environment) = own.environment() {
        config["environment"] = environment.descriptor();
        config["auth"] = environment.auth_descriptor();
    }
    if let Ok(hostname) = sysinfo::System::host_name() {
        config["hostname"] = json!(hostname);
    }
    if let Some(scratch) = scratch {
        config["scratchWorkspaceRoot"] = json!(scratch);
    }
    Ok(json!({ "version": 1, "type": "snapshot", "config": config }))
}

pub fn provider_statuses(providers: Value) -> Value {
    json!({ "version": 1, "type": "providerStatuses", "payload": { "providers": providers } })
}

pub fn settings_updated(settings: Value) -> Value {
    json!({ "version": 1, "type": "settingsUpdated", "payload": { "settings": settings } })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn config_snapshot_returns_a_parse_error_for_invalid_keybindings()
    -> Result<(), Box<dyn std::error::Error>> {
        let base = tempfile::tempdir()?;
        let own = Own::open(base.path(), base.path())?;
        assert!(snapshot_with_keybindings(&own, None, "{").is_err());
        let snapshot = snapshot(&own, None)?;
        assert!(snapshot["config"]["keybindings"].is_array());
        assert!(snapshot["config"]["issues"].is_array());
        Ok(())
    }
}
