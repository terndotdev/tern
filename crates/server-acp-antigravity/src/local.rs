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
/// is not Antigravity's. `host` is the environment the bridge runs with, whose `HOME` is the
/// home directory (`HostProcess.HomeDirectory`).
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
    let home_directory = PathBuf::from(host.get("HOME").cloned().unwrap_or_default());
    // `resolveAntigravityUserHome` off Windows: `environment.HOME || home`.
    let user_home = environment
        .get("HOME")
        .filter(|home| !home.is_empty())
        .map_or_else(|| home_directory.clone(), PathBuf::from);
    let gemini_home = match environment.get("GEMINI_HOME").map(|home| home.trim()) {
        Some(home) if !home.is_empty() => PathBuf::from(home),
        _ => user_home.join(".gemini"),
    };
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

impl AntigravityInstance {
    /// `resolveExecutable`: the custom executable, or `agy` on the instance's PATH, made
    /// absolute. It fails as the setup error upstream's `makeRuntime` turns into a transport
    /// error.
    pub fn resolve_executable(&self) -> Result<PathBuf, AcpError> {
        let custom = !self.binary_path.is_empty();
        let command = if custom { &self.binary_path } else { "agy" };
        match resolve_command_path(command, &self.environment) {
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
    environment.insert("AGY_CLI_DISABLE_AUTO_UPDATE".into(), "true".into());
    environment
}

/// `resolveCommandPath` off Windows: an explicit path when it is an executable file, else the
/// first executable match on `PATH` (or `Path`, `path`). An empty component of a PATH that is not
/// empty is the working directory. Upstream caches misses for 30 seconds; each runtime here looks
/// again.
pub fn resolve_command_path(
    command: &str,
    environment: &HashMap<String, String>,
) -> Option<PathBuf> {
    if command.contains('/') {
        let path = PathBuf::from(command);
        return is_executable_file(&path).then_some(path);
    }
    let path_value = ["PATH", "Path", "path"]
        .iter()
        .find_map(|key| environment.get(*key))
        .map(String::as_str)
        .unwrap_or_default();
    if path_value.is_empty() {
        return None;
    }
    // `anchorsCwd`: a match through an empty component is made absolute, a literal "." is not.
    let anchors_cwd = path_value
        .split(':')
        .find(|entry| entry.is_empty() || *entry == ".")
        == Some("");
    let mut seen: Vec<&str> = Vec::new();
    for entry in path_value.split(':') {
        let entry = if entry.is_empty() { "." } else { entry };
        if seen.contains(&entry) {
            continue;
        }
        seen.push(entry);
        let candidate = if anchors_cwd && entry == "." {
            std::env::current_dir().ok()?.join(command)
        } else {
            Path::new(entry).join(command)
        };
        if is_executable_file(&candidate) {
            return Some(candidate);
        }
    }
    None
}

/// `isExecutableFile` off Windows: a file (links followed) this process may run
/// (`access(X_OK)`).
#[cfg(unix)]
fn is_executable_file(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|metadata| metadata.is_file())
        && nix::unistd::access(path, nix::unistd::AccessFlags::X_OK).is_ok()
}

/// `isExecutableFile` on Windows: a file whose extension `PATHEXT` lists.
#[cfg(windows)]
fn is_executable_file(path: &Path) -> bool {
    let pathext = std::env::var("PATHEXT").unwrap_or_default();
    let list = if pathext.trim().is_empty() {
        ".COM;.EXE;.BAT;.CMD"
    } else {
        &pathext
    };
    std::fs::metadata(path).is_ok_and(|metadata| metadata.is_file())
        && path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| {
                list.split(';').any(|known| {
                    known
                        .trim()
                        .strip_prefix('.')
                        .is_some_and(|known| known.eq_ignore_ascii_case(ext))
                })
            })
}
