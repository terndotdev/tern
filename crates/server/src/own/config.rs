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

use serde_json::{Value, json};

use super::Own;

const KEYBINDINGS: &str = include_str!("baseline/keybindings-defaults.json");

pub fn snapshot(own: &Own) -> Value {
    let keybindings: Value =
        serde_json::from_str(KEYBINDINGS).expect("the recorded keybindings are JSON");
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
    json!({ "version": 1, "type": "snapshot", "config": config })
}

pub fn provider_statuses(providers: Value) -> Value {
    json!({ "version": 1, "type": "providerStatuses", "payload": { "providers": providers } })
}

pub fn settings_updated(settings: Value) -> Value {
    json!({ "version": 1, "type": "settingsUpdated", "payload": { "settings": settings } })
}
