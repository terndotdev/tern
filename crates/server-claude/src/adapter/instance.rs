//! A Claude instance as the adapter runs it: its settings (`ClaudeSettings`) and the environment
//! Claude Code runs with (`createClaudeAdapterV2`: `mergeClaudeProcessEnvironment`, then
//! `makeClaudeEnvironment`, in `provider/Drivers/ClaudeHome.ts`).

pub mod binary;

use std::collections::HashMap;

use serde_json::{Map, Value, json};
use tern_server_files::{json as lenient, node};
use tern_server_paths::programs;
use tern_server_provider::instance_environment::merge_instance_environment;

use crate::query::options::InstanceSettings;
use crate::query::settings::{home_path, is_custom_home};

/// The driver Claude's instances have.
pub const DRIVER: &str = "claudeAgent";

/// A Claude Code session that launched the server exports these. A `claude` spawned with them
/// would act as part of that session: its id, messaging socket and token, and effort
/// (`CLAUDE_HOST_SESSION_VARIABLES`).
const HOST_SESSION_VARIABLES: [&str; 12] = [
    "CLAUDECODE",
    "CLAUDE_CODE_SESSION_ID",
    "CLAUDE_CODE_HOST_SESSION_ID",
    "CLAUDE_CODE_CHILD_SESSION",
    "CLAUDE_CODE_SESSION_ATTENDED",
    "CLAUDE_CODE_MESSAGING_SOCKET",
    "CLAUDE_CODE_MESSAGING_TOKEN",
    "CLAUDE_CODE_EXECPATH",
    "CLAUDE_CODE_DESKTOP_APP_VERSION",
    "CLAUDE_EFFORT",
    "CLAUDE_PID",
    "CLAUDE_AGENT_SDK_VERSION",
];

/// The entrypoint Claude Code reports, unless its settings name another. It names tern.
const ENTRYPOINT: &str = "tern";

/// The instance's settings as `ClaudeSettings` decodes them.
#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    pub enabled: bool,
    /// `binaryPath` with a leading `~` expanded, or the `claude` [`binary::lookup`] found when
    /// the user set none, as the Claude Agent SDK starts it ([`binary::executable`]).
    pub binary_path: String,
    pub home_path: String,
    pub launch_args: String,
    pub auto_compact_window: String,
    pub custom_models: Value,
}

impl Settings {
    /// What the query options read of them.
    pub fn query(&self) -> InstanceSettings {
        InstanceSettings {
            binary_path: self.binary_path.clone(),
            launch_args: self.launch_args.clone(),
            auto_compact_window: self.auto_compact_window.clone(),
        }
    }
}

/// An instance the adapter runs.
#[derive(Debug, Clone, PartialEq)]
pub struct Instance {
    pub instance_id: String,
    pub settings: Settings,
    /// The environment Claude Code runs with.
    pub environment: Map<String, Value>,
    /// The host user's home folder.
    pub home: String,
    /// The Claude home (`resolveClaudeHomePath`).
    pub claude_home: String,
    /// The instance runs Claude on a home other than the host's.
    pub custom_home: bool,
}

/// The instance `entry` (a `providerInstances` value, secrets materialized) as the adapter runs
/// it, or `None` when it is not Claude's. `host` is the environment the server's agents start
/// from.
pub fn resolve(
    instance_id: &str,
    entry: &Value,
    host: &HashMap<String, String>,
) -> Option<Instance> {
    let config = &entry["config"];
    if entry["driver"] != DRIVER {
        return None;
    }
    let text = |key: &str| config[key].as_str().unwrap_or_default().to_owned();
    let trimmed = |key: &str| text(key).trim().to_owned();
    let home = programs::home(host).unwrap_or_default().to_owned();
    let binary = trimmed("binaryPath");
    let mut settings = Settings {
        enabled: config["enabled"].as_bool().unwrap_or(true),
        binary_path: if binary::is_default(&binary) {
            binary::lookup(
                host.get("PATH").map(String::as_str),
                &home,
                binary::runnable,
            )
        } else {
            node::expand_home(&binary, &home)
        },
        home_path: trimmed("homePath"),
        launch_args: text("launchArgs"),
        auto_compact_window: trimmed("autoCompactWindow"),
        custom_models: config
            .get("customModels")
            .cloned()
            .unwrap_or_else(|| json!([])),
    };
    let base = process_environment(&settings, &entry["environment"], host);
    settings.binary_path = binary::executable(settings.binary_path, &base);
    let environment = claude_environment(&settings, base, &home);
    let config_dir = environment.get("CLAUDE_CONFIG_DIR").map(String::as_str);
    let claude_home = home_path(&settings.home_path, config_dir, &home);
    let custom_home = is_custom_home(
        &settings.home_path,
        config_dir,
        host.get("CLAUDE_CONFIG_DIR").map(String::as_str),
    );
    Some(Instance {
        instance_id: instance_id.to_owned(),
        settings,
        environment: environment
            .into_iter()
            .map(|(name, value)| (name, Value::String(value)))
            .collect(),
        home,
        claude_home,
        custom_home,
    })
}

/// `mergeClaudeProcessEnvironment`: the host's environment without what ties a `claude` to a
/// session that launched the server, with the instance's variables over it. Claude Code reads
/// its entrypoint from the process, not its settings' `env`, so a settings value is applied here.
fn process_environment(
    settings: &Settings,
    instance_environment: &Value,
    host: &HashMap<String, String>,
) -> HashMap<String, String> {
    let mut base = host.clone();
    base.insert("CLAUDE_CODE_ENTRYPOINT".into(), ENTRYPOINT.into());
    for name in HOST_SESSION_VARIABLES {
        base.remove(name);
    }
    // Commands Claude runs inherit its environment, so an Electron app they start would run as
    // Node and exit.
    base.remove("ELECTRON_RUN_AS_NODE");
    let mut environment = merge_instance_environment(instance_environment, &base);
    // A turned-off Claude never runs, so its settings stay unread.
    if !settings.enabled {
        return environment;
    }
    let home = programs::home(&environment).unwrap_or_default();
    let config_dir = config_dir(settings, &environment, home);
    if let Some(entrypoint) =
        settings_env_text(&config_dir, "CLAUDE_CODE_ENTRYPOINT").filter(|value| !value.is_empty())
    {
        environment.insert("CLAUDE_CODE_ENTRYPOINT".into(), entrypoint);
    }
    environment
}

/// `makeClaudeEnvironment`: a custom home goes through `CLAUDE_CONFIG_DIR`, since changing
/// `HOME` would hide the login Keychain's credentials.
fn claude_environment(
    settings: &Settings,
    mut base: HashMap<String, String>,
    home: &str,
) -> HashMap<String, String> {
    if !settings.home_path.is_empty() {
        base.insert(
            "CLAUDE_CONFIG_DIR".into(),
            home_path(&settings.home_path, None, home),
        );
    }
    base
}

/// `resolveClaudeConfigDirPath` without a folder: the home setting, else `CLAUDE_CONFIG_DIR`,
/// else `~/.claude`.
fn config_dir(settings: &Settings, environment: &HashMap<String, String>, home: &str) -> String {
    if !settings.home_path.is_empty() {
        return home_path(&settings.home_path, None, home);
    }
    match environment
        .get("CLAUDE_CONFIG_DIR")
        .map(|dir| dir.trim())
        .filter(|dir| !dir.is_empty())
    {
        Some(dir) => home_path("", Some(dir), home),
        None => node::join(&[home, ".claude"]),
    }
}

/// Claude Code's managed settings on this platform, the lowest precedence first
/// (`claudeManagedSettingsPaths`).
fn managed_settings() -> Vec<String> {
    let folders = if cfg!(target_os = "macos") {
        vec!["/Library/Application Support/ClaudeCode".to_owned()]
    } else if cfg!(windows) {
        ["ProgramData", "ProgramFiles"]
            .into_iter()
            .filter_map(|name| std::env::var(name).ok().filter(|folder| !folder.is_empty()))
            .map(|folder| node::join(&[&folder, "ClaudeCode"]))
            .collect()
    } else {
        vec!["/etc/claude-code".to_owned()]
    };
    folders
        .iter()
        .map(|folder| node::join(&[folder, "managed-settings.json"]))
        .collect()
}

/// `readClaudeSettingsEnv(config, undefined, environment)[name]`: the user's settings in
/// `config_dir`, then the managed ones, a later file's value winning. A file whose `env` has a
/// value of the wrong type is skipped whole, as upstream's decoder refuses it.
pub fn settings_env_text(config_dir: &str, name: &str) -> Option<String> {
    let files =
        std::iter::once(node::join(&[config_dir, "settings.json"])).chain(managed_settings());
    let mut found = None;
    for file in files {
        let Some(env) = std::fs::read_to_string(&file)
            .ok()
            .and_then(|text| lenient::parse_lenient(&text))
            .and_then(|settings| settings_env(&settings))
        else {
            continue;
        };
        if let Some(value) = env.get(name) {
            found = value.as_str().map(str::to_owned);
        }
    }
    found
}

/// A settings file's `env` as `SettingsEnv` decodes it, `None` when the decoder refuses the file.
fn settings_env(settings: &Value) -> Option<Map<String, Value>> {
    let settings = settings.as_object()?;
    let env = match settings.get("env") {
        None => return Some(Map::new()),
        Some(Value::Object(env)) => env,
        Some(_) => return None,
    };
    let strings = [
        "ANTHROPIC_BASE_URL",
        "CLAUDE_CODE_ENTRYPOINT",
        "CLAUDE_CODE_PLUGIN_DIRS",
    ];
    strings
        .iter()
        .all(|name| env.get(*name).is_none_or(Value::is_string))
        .then(|| env.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host(home: &str) -> HashMap<String, String> {
        HashMap::from([
            ("HOME".to_owned(), home.to_owned()),
            ("PATH".to_owned(), "/bin".to_owned()),
            ("CLAUDECODE".to_owned(), "1".to_owned()),
            ("ELECTRON_RUN_AS_NODE".to_owned(), "1".to_owned()),
        ])
    }

    #[test]
    fn a_claude_instance_runs_apart_from_a_session_that_launched_the_server() {
        let scratch = tempfile::tempdir().unwrap();
        let home = scratch.path().to_str().unwrap();
        let entry = json!({
            "driver": "claudeAgent",
            "config": { "binaryPath": " ~/bin/claude ", "homePath": "~/work-claude", "launchArgs": "--verbose" },
            "environment": [{ "name": "EXTRA", "value": "x" }],
        });
        let instance = resolve("claude-work", &entry, &host(home)).unwrap();
        assert_eq!(
            instance.settings.binary_path,
            node::join(&[home, "bin/claude"])
        );
        let work = node::join(&[home, "work-claude"]);
        assert_eq!(instance.claude_home, work);
        assert!(instance.custom_home);
        let env = &instance.environment;
        assert_eq!(env["CLAUDE_CONFIG_DIR"], json!(work));
        assert_eq!(env["CLAUDE_CODE_ENTRYPOINT"], "tern");
        assert_eq!(env["EXTRA"], "x");
        assert!(env.get("CLAUDECODE").is_none());
        assert!(env.get("ELECTRON_RUN_AS_NODE").is_none());

        assert!(resolve("codex", &json!({ "driver": "codex" }), &host(home)).is_none());
        // A leftover setting that kept an instance on the bridge's adapter is ignored.
        let bridged = json!({ "driver": "claudeAgent", "config": { "adapter": "bridge" } });
        assert!(resolve("claude-old", &bridged, &host(home)).is_some());
    }

    #[test]
    fn claude_from_the_installer_is_found_off_path_but_a_set_path_stays() {
        let scratch = tempfile::tempdir().unwrap();
        let home = scratch.path().to_str().unwrap();
        let native = binary::native_install(home).unwrap();
        std::fs::create_dir_all(native.parent().unwrap()).unwrap();
        std::fs::write(&native, "#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&native, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let found = |binary: &str| {
            let entry = json!({ "driver": "claudeAgent", "config": { "binaryPath": binary } });
            resolve("claudeAgent", &entry, &host(home))
                .unwrap()
                .settings
                .binary_path
        };
        assert_eq!(found(""), native.display().to_string());
        assert_eq!(found("claude"), native.display().to_string());
        assert_eq!(found("/missing/claude"), "/missing/claude");
    }

    #[test]
    fn the_settings_entrypoint_replaces_the_default_unless_the_file_is_refused() {
        let scratch = tempfile::tempdir().unwrap();
        let home = scratch.path().to_str().unwrap();
        let claude = scratch.path().join(".claude");
        std::fs::create_dir_all(&claude).unwrap();
        let entry = json!({ "driver": "claudeAgent", "config": {} });
        std::fs::write(
            claude.join("settings.json"),
            r#"{ "env": { "CLAUDE_CODE_ENTRYPOINT": "sdk-ts", }, }"#,
        )
        .unwrap();
        let instance = resolve("claudeAgent", &entry, &host(home)).unwrap();
        assert_eq!(instance.environment["CLAUDE_CODE_ENTRYPOINT"], "sdk-ts");
        assert_eq!(instance.settings.binary_path, "claude");
        assert!(!instance.custom_home);

        std::fs::write(
            claude.join("settings.json"),
            r#"{ "env": { "CLAUDE_CODE_ENTRYPOINT": "sdk-ts", "ANTHROPIC_BASE_URL": 1 } }"#,
        )
        .unwrap();
        let instance = resolve("claudeAgent", &entry, &host(home)).unwrap();
        assert_eq!(instance.environment["CLAUDE_CODE_ENTRYPOINT"], "tern");
    }
}
