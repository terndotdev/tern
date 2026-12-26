//! How tern starts agy for an Antigravity instance, from the bridge's
//! `bridge/src/antigravityLocal.ts`. `setupMode: "existing"` runs the user's own `agy acp`, on
//! PATH or at the instance's `binaryPath`, signed in as the user is, with its profile at
//! `~/.gemini` (or `$GEMINI_HOME`) and its app data in `antigravity-cli`. The managed mode, with
//! tern's own profile, browser helper and installation, gets its spawn from the provider
//! registry in the bridge (`host`).

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde_json::Value;
use tern_server_acp_core::rpc::AcpError;
use tern_server_paths::programs;
use tern_server_provider::instance_environment::{expand_home_path, merge_instance_environment};

/// The driver Antigravity instances have.
pub const ANTIGRAVITY_DRIVER: &str = "antigravity";

/// `STRIPPED_LOCAL_ENV_KEYS`, compared in upper case.
const STRIPPED_LOCAL_ENV_KEYS: [&str; 2] = ["ELECTRON_RUN_AS_NODE", "CHROME_CRASHPAD_PIPE_NAME"];

/// `setupMode`: unset is managed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SetupMode {
    Existing,
    Managed,
}

/// An Antigravity instance as the flavor runs it.
#[derive(Debug, Clone, PartialEq)]
pub struct AntigravityInstance {
    pub mode: SetupMode,
    /// `processEnvironment`: the server's environment with the instance's variables over it.
    pub environment: HashMap<String, String>,
    /// `binaryPath`, trimmed and with `~` expanded; empty runs `agy` from PATH.
    pub binary_path: String,
    /// `geminiHome`: agy's profile folder.
    pub gemini_home: PathBuf,
}

/// The instance `entry` (a `providerInstances` value, secrets materialized), or `None` when it
/// is not Antigravity's. `host` is the environment the bridge runs with, which names the home
/// directory (`HostProcess.HomeDirectory`).
pub fn antigravity_instance(
    entry: &Value,
    host: &HashMap<String, String>,
) -> Option<AntigravityInstance> {
    if entry["driver"] != ANTIGRAVITY_DRIVER {
        return None;
    }
    let config = &entry["config"];
    let mode = if config["setupMode"] == "existing" {
        SetupMode::Existing
    } else {
        SetupMode::Managed
    };
    let environment = merge_instance_environment(&entry["environment"], host);
    let home_directory = PathBuf::from(programs::home(host).unwrap_or_default());
    let user_home = user_home(&environment, &home_directory);
    let gemini_home = gemini_home(&environment, &user_home);
    let binary_path = expand_home_path(
        config["binaryPath"].as_str().unwrap_or_default().trim(),
        &home_directory,
    );
    Some(AntigravityInstance {
        mode,
        environment,
        binary_path,
        gemini_home,
    })
}

fn variable<'a>(env: &'a HashMap<String, String>, name: &str) -> Option<&'a str> {
    if cfg!(windows) {
        env.iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    } else {
        env.get(name).map(String::as_str)
    }
}

const FILE_STORAGE: &str = "AGY_CLI_FORCE_FILE_TOKEN_STORAGE";

/// Whether the existing-mode check must skip the OS credential store.
pub fn file_storage_forced(env: &HashMap<String, String>) -> bool {
    variable(env, "TERN_KEYCHAIN") == Some("off")
        || variable(env, FILE_STORAGE)
            .is_some_and(|value| value.trim().eq_ignore_ascii_case("true") || value.trim() == "1")
}

/// The CLI and the existing-mode sign-in check must use the same profile.
pub fn gemini_home(environment: &HashMap<String, String>, user_home: &Path) -> PathBuf {
    match variable(environment, "GEMINI_HOME").map(str::trim) {
        Some(home) if !home.is_empty() => PathBuf::from(home),
        _ => user_home.join(".gemini"),
    }
}

/// `resolveAntigravityUserHome`.
pub fn user_home(environment: &HashMap<String, String>, home: &Path) -> PathBuf {
    let set = |key: &str| variable(environment, key).filter(|value| !value.is_empty());
    if cfg!(windows) {
        if let Some(profile) = set("USERPROFILE") {
            return profile.into();
        }
        if let (Some(drive), Some(path)) = (set("HOMEDRIVE"), set("HOMEPATH")) {
            return format!("{drive}{path}").into();
        }
        return home.to_path_buf();
    }
    set("HOME").map_or_else(|| home.to_path_buf(), PathBuf::from)
}

impl AntigravityInstance {
    /// `resolveExecutable`: the custom executable, or `agy` on the instance's PATH, made
    /// absolute. It fails as the setup error upstream's `makeRuntime` turns into a transport
    /// error.
    pub fn resolve_executable(&self) -> Result<PathBuf, AcpError> {
        let custom = !self.binary_path.is_empty();
        let command = if custom { &self.binary_path } else { "agy" };
        match programs::find(command, &self.environment) {
            Some(resolved) => Ok(std::path::absolute(&resolved).unwrap_or(resolved)),
            None => Err(AcpError::transport(if custom {
                "The custom agy executable is missing or not executable."
            } else {
                "The agy CLI is not installed or was not found on PATH."
            })),
        }
    }
}

/// `localAgyEnvironment`: `base` without the variables an Electron parent leaves, with agy's
/// own updates off.
pub fn local_agy_environment(base: &HashMap<String, String>) -> HashMap<String, String> {
    let mut environment: HashMap<String, String> = base
        .iter()
        .filter(|(key, _)| !STRIPPED_LOCAL_ENV_KEYS.contains(&key.to_uppercase().as_str()))
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    if variable(base, "TERN_KEYCHAIN") == Some("off") {
        programs::set(&mut environment, FILE_STORAGE, "true".into());
    }
    programs::set(
        &mut environment,
        "AGY_CLI_DISABLE_AUTO_UPDATE",
        "true".into(),
    );
    environment
}
