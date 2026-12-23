//! A provider instance's environment as its agent runs with it (`mergeProviderInstanceEnvironment`
//! and `expandHomePath` in `provider-core`).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::Value;
use tern_server_paths::programs;

/// The environment agents start from, read each time one starts: the login shell's part of it
/// changes when the user installs a CLI while the server runs.
pub type HostEnvironment = Arc<dyn Fn() -> HashMap<String, String> + Send + Sync>;

/// The variables whose `~` a spawn would not expand (`HOME_PATH_VARIABLES`).
const HOME_PATH_VARIABLES: [&str; 3] = ["CODEX_HOME", "CLAUDE_CONFIG_DIR", "GROK_HOME"];

/// `mergeProviderInstanceEnvironment`: the instance's variables with a value over `host`.
pub fn merge_instance_environment(
    environment: &Value,
    host: &HashMap<String, String>,
) -> HashMap<String, String> {
    let mut merged = host.clone();
    let home = PathBuf::from(programs::home(host).unwrap_or_default());
    for variable in environment.as_array().into_iter().flatten() {
        let (Some(name), Some(value)) = (variable["name"].as_str(), variable["value"].as_str())
        else {
            continue;
        };
        let value = if HOME_PATH_VARIABLES.contains(&name) {
            expand_home_path(value, &home)
        } else {
            value.to_owned()
        };
        programs::set(&mut merged, name, value);
    }
    merged
}

/// `expandHomePath`.
pub fn expand_home_path(value: &str, home: &Path) -> String {
    tern_server_paths::expand_home(value, &home.to_string_lossy())
}
