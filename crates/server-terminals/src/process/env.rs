//! The environment a terminal shell starts with.

use std::collections::{BTreeMap, HashMap};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use serde_json::Value;
use tern_server_paths::programs;

use super::AGENT_THREAD_ENV;
use super::locale::names_locale;

/// The default instances of the built-in drivers tern runs (upstream's, without the drivers
/// tern dropped).
const BUILTIN_DEFAULT_INSTANCES: &[(&str, &str)] = &[
    ("codex", "codex"),
    ("claudeAgent", "claudeAgent"),
    ("antigravity", "antigravity"),
];

const TERMINAL_ENV_BLOCKLIST: &[&str] = &[
    "PORT",
    "ELECTRON_RENDERER_PORT",
    "ELECTRON_RUN_AS_NODE",
    "TMUX",
    "TMUX_PANE",
    "STY",
    "WINDOW",
    "ZELLIJ",
    "ZELLIJ_SESSION_NAME",
    "ZELLIJ_PANE_ID",
];

pub fn expand_home_path(value: &str, home: &Path) -> String {
    tern_server_paths::expand_home(value, &home.to_string_lossy())
}

fn expand_home_variable(name: &str, value: &str, home: &Path) -> String {
    if ["CODEX_HOME", "CLAUDE_CONFIG_DIR"]
        .iter()
        .any(|known| same_name(known, name))
    {
        expand_home_path(value, home)
    } else {
        value.to_owned()
    }
}

/// Whether two names are one variable. Windows reads a name in any case.
fn same_name(a: &str, b: &str) -> bool {
    if cfg!(windows) {
        a.eq_ignore_ascii_case(b)
    } else {
        a == b
    }
}

/// Sets `name` in `env`, whichever way `env` spells it.
fn set(env: &mut BTreeMap<String, String>, name: &str, value: String) {
    let known = env.keys().find(|known| same_name(known, name)).cloned();
    env.insert(known.unwrap_or_else(|| name.to_owned()), value);
}

fn should_exclude_env_key(key: &str) -> bool {
    let upper = key.to_ascii_uppercase();
    // The server's own settings, and T3 Code's when tern was started from one of its terminals.
    // A tern that leaves the Keychain alone keeps what runs in its terminals from it too.
    (upper.starts_with("TERN_") && upper != "TERN_KEYCHAIN")
        || upper.starts_with("T3CODE_")
        || upper.starts_with("VITE_")
        || TERMINAL_ENV_BLOCKLIST.contains(&upper.as_str())
}

fn strip_appimage_runtime_env(env: &mut BTreeMap<String, String>) {
    if !env.contains_key("APPIMAGE") && !env.contains_key("APPDIR") {
        return;
    }
    for key in ["APPIMAGE", "APPDIR", "ARGV0", "OWD"] {
        env.remove(key);
    }
    let Some(app_dir) = env.get("APPDIR").cloned() else {
        return;
    };
    let app_parts: Vec<&str> = app_dir
        .split('/')
        .filter(|p| !p.is_empty() && *p != ".")
        .collect();
    if app_parts.is_empty() || !app_dir.starts_with('/') {
        return;
    }
    for key in [
        "PATH",
        "LD_LIBRARY_PATH",
        "XDG_DATA_DIRS",
        "GSETTINGS_SCHEMA_DIR",
    ] {
        let Some(value) = env.get(key).cloned() else {
            continue;
        };
        let sep = if key == "LD_LIBRARY_PATH" {
            |c: char| c == ':' || c == ';'
        } else {
            |c: char| c == ':'
        };
        let kept: Vec<&str> = value
            .split(sep)
            .filter(|segment| {
                if !segment.starts_with('/') {
                    return true;
                }
                let parts: Vec<&str> = segment
                    .split('/')
                    .filter(|p| !p.is_empty() && *p != ".")
                    .collect();
                parts.len() < app_parts.len()
                    || parts.contains(&"..")
                    || parts[..app_parts.len()] != app_parts[..]
            })
            .collect();
        if kept.is_empty() {
            env.remove(key);
        } else if kept.len() == 1 && kept[0].is_empty() {
            env.insert(key.to_owned(), ":".to_owned());
        } else {
            env.insert(key.to_owned(), kept.join(":"));
        }
    }
}

/// `utf8_locale` is the `LANG` of a terminal whose environment names no
/// locale.
pub fn create_spawn_env(
    base_env: &BTreeMap<String, String>,
    runtime_env: Option<&BTreeMap<String, String>>,
    home: &Path,
    thread_id: &str,
    app_version: &str,
    utf8_locale: &str,
) -> Vec<(OsString, OsString)> {
    let mut spawn_env = BTreeMap::new();
    for (key, value) in base_env {
        if should_exclude_env_key(key) {
            continue;
        }
        spawn_env.insert(key.clone(), value.clone());
    }
    set(&mut spawn_env, "TERM_PROGRAM", "tern".to_owned());
    set(
        &mut spawn_env,
        "TERM_PROGRAM_VERSION",
        app_version.to_owned(),
    );
    if let Some(runtime) = runtime_env {
        for (key, value) in runtime {
            set(&mut spawn_env, key, expand_home_variable(key, value, home));
        }
    }
    set(&mut spawn_env, AGENT_THREAD_ENV, thread_id.to_owned());
    let colorterm_unset = spawn_env.get("COLORTERM").is_none_or(String::is_empty);
    let runtime_overrode_colorterm = runtime_env.is_some_and(|env| env.contains_key("COLORTERM"));
    if colorterm_unset && !runtime_overrode_colorterm {
        spawn_env.insert("COLORTERM".to_owned(), "truecolor".to_owned());
    }
    // Windows programs read UTF-8 whatever this says, and Git Bash asks the system for the
    // user's own locale only without it.
    if !cfg!(windows) && !names_locale(&spawn_env) {
        spawn_env.insert("LANG".to_owned(), utf8_locale.to_owned());
    }
    let fish_features = spawn_env.get("fish_features").cloned();
    if !fish_features
        .as_deref()
        .is_some_and(|f| f.contains("query-term"))
    {
        let next = match fish_features {
            Some(existing) if !existing.is_empty() => format!("{existing},no-query-term"),
            _ => "no-query-term".to_owned(),
        };
        spawn_env.insert("fish_features".to_owned(), next);
    }
    strip_appimage_runtime_env(&mut spawn_env);
    spawn_env
        .into_iter()
        .map(|(k, v)| (OsString::from(k), OsString::from(v)))
        .collect()
}

pub fn current_base_env() -> BTreeMap<String, String> {
    programs::process_environment().into_iter().collect()
}

/// `base_env` with the folders on `PATH` that an installer added since the server started, which
/// a new terminal has on Windows. Elsewhere its shell reads them from the user's profile.
pub fn with_installed_programs(base_env: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    let base_env = base_env.clone().into_iter().collect();
    programs::with_installed(base_env).into_iter().collect()
}

pub fn home_directory(base_env: &BTreeMap<String, String>) -> PathBuf {
    programs::home(&base_env.clone().into_iter().collect())
        .filter(|home| !home.is_empty())
        .map_or_else(|| PathBuf::from("/"), PathBuf::from)
}

/// Resolves `providerInstanceId` environment variables from settings (`for_bridge` view so secrets
/// are filled in), matching `resolveProviderInstanceTerminalEnvironment`.
pub fn resolve_provider_instance_env(
    settings: &Value,
    provider_instance_id: &str,
    extra_env: Option<&BTreeMap<String, String>>,
    home: &Path,
) -> Result<BTreeMap<String, String>, String> {
    let mut instances: HashMap<String, Value> = settings
        .get("providerInstances")
        .and_then(Value::as_object)
        .map(|obj| obj.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
        .unwrap_or_default();

    for (id, driver) in BUILTIN_DEFAULT_INSTANCES {
        instances
            .entry((*id).to_owned())
            .or_insert_with(|| serde_json::json!({ "driver": driver }));
    }

    if let Some(projects) = settings
        .get("projectSettingsOverrides")
        .and_then(Value::as_object)
    {
        for overrides in projects.values() {
            let Some(project_instances) = overrides
                .get("providerInstances")
                .and_then(Value::as_object)
            else {
                continue;
            };
            for (id, project_override) in project_instances {
                if project_override.get("enabled").and_then(Value::as_bool) != Some(true) {
                    continue;
                }
                if let Some(existing) = instances.get_mut(id)
                    && existing.get("enabled").and_then(Value::as_bool) != Some(true)
                    && let Some(obj) = existing.as_object_mut()
                {
                    obj.insert("enabled".to_owned(), Value::Bool(true));
                }
            }
        }
    }

    let Some(instance) = instances.get(provider_instance_id) else {
        return Err(format!("not_found:{provider_instance_id}"));
    };

    let mut resolved: BTreeMap<String, String> = extra_env.cloned().unwrap_or_default();
    if let Some(variables) = instance.get("environment").and_then(Value::as_array) {
        for var in variables {
            let Some(name) = var.get("name").and_then(Value::as_str) else {
                continue;
            };
            let Some(value) = var.get("value").and_then(Value::as_str) else {
                continue;
            };
            resolved.insert(name.to_owned(), expand_home_variable(name, value, home));
        }
    }

    let driver = instance.get("driver").and_then(Value::as_str).unwrap_or("");
    let config = instance.get("config");
    if driver == "codex"
        && let Some(cfg) = config
    {
        let shadow = cfg
            .get("shadowHomePath")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        let home_path = cfg
            .get("homePath")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        if !shadow.is_empty() {
            resolved.insert(
                "CODEX_HOME".to_owned(),
                tern_server_paths::lexical(&PathBuf::from(expand_home_path(shadow, home)))
                    .to_string_lossy()
                    .into_owned(),
            );
        } else if !home_path.is_empty() {
            resolved.insert(
                "CODEX_HOME".to_owned(),
                tern_server_paths::lexical(&PathBuf::from(expand_home_path(home_path, home)))
                    .to_string_lossy()
                    .into_owned(),
            );
        }
    } else if driver == "claudeAgent"
        && let Some(home_path) = config
            .and_then(|c| c.get("homePath"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    {
        resolved.insert(
            "CLAUDE_CONFIG_DIR".to_owned(),
            tern_server_paths::lexical(&PathBuf::from(expand_home_path(home_path, home)))
                .to_string_lossy()
                .into_owned(),
        );
    }

    Ok(resolved)
}
