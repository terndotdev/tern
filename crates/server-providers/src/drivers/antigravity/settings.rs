//! An Antigravity instance's settings (`AntigravitySettings` with tern's `setupMode`) and what
//! follows from them: the user's home, the managed profile and runtime temp folders, and the
//! permission modes a managed profile remembers.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tern_server_acp_antigravity::profile::AuthConfig;
use tern_server_provider::instance_environment::{expand_home_path, merge_instance_environment};

const AUTH_METHODS: [&str; 4] = [
    "oauth-personal",
    "oauth-business",
    "gemini-api-key",
    "agent-platform",
];

/// `setupMode`: the user's own `agy`, or tern's managed one. Unset is managed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    Existing,
    Managed,
}

/// An instance's settings with what follows from them.
#[derive(Debug, Clone)]
pub(crate) struct Settings {
    pub mode: Mode,
    pub auth: AuthConfig,
    /// `binaryPath`, trimmed and with `~` expanded; empty picks one automatically.
    pub binary_path: String,
    /// The server's environment with the instance's variables over it.
    pub environment: HashMap<String, String>,
    /// `resolveAntigravityUserHome`.
    pub user_home: PathBuf,
    /// The user's own agy profile: `GEMINI_HOME`, or `~/.gemini`.
    pub gemini_home: PathBuf,
    /// The managed profile, `<state>/providers/antigravity/<sha256(id)>`.
    pub profile: PathBuf,
    /// The managed runtime temp folder, beside the profile.
    pub runtime_temp: PathBuf,
}

/// Why `config` does not read as Antigravity's, when it does not.
pub(crate) fn check(config: &Value) -> Result<(), String> {
    let string = |key: &str| config.get(key).is_none_or(Value::is_string);
    if let Some(method) = config.get("authMethod")
        && !method
            .as_str()
            .is_some_and(|method| AUTH_METHODS.contains(&method))
    {
        return Err(format!(
            "authMethod must be one of {}.",
            AUTH_METHODS.join(", ")
        ));
    }
    if let Some(mode) = config.get("setupMode")
        && !matches!(mode.as_str(), Some("existing" | "managed"))
    {
        return Err("setupMode must be existing or managed.".into());
    }
    for key in ["gcpProject", "gcpLocation", "binaryPath"] {
        if !string(key) {
            return Err(format!("{key} must be a string."));
        }
    }
    if config
        .get("apiKey")
        .is_some_and(|key| !key.is_string() && !key.is_object())
    {
        return Err("apiKey must be a string or a secret reference.".into());
    }
    if config
        .get("customModels")
        .is_some_and(|models| !models.is_array())
    {
        return Err("customModels must be a list.".into());
    }
    Ok(())
}

/// `key`: the instance id's SHA-256, so ids that differ only in case stay apart on a
/// case-insensitive disk.
pub(crate) fn instance_key(instance_id: &str) -> String {
    Sha256::digest(instance_id.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// `resolveAntigravityInstanceDirectories`: the profile, and the runtime temp folder beside it
/// (a longer name would push archive members past Windows' path limit).
pub(crate) fn instance_directories(state_dir: &Path, instance_id: &str) -> (PathBuf, PathBuf) {
    let key = instance_key(instance_id);
    (
        state_dir.join("providers").join("antigravity").join(&key),
        state_dir.join("antigravity-tmp").join(&key[..12]),
    )
}

/// `resolveAntigravityUserHome`.
fn user_home(environment: &HashMap<String, String>, home: &Path) -> PathBuf {
    let set = |key: &str| environment.get(key).filter(|value| !value.is_empty());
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

pub(super) const GOOGLE_TOKEN_FILES: [&str; 3] = [
    "antigravity-oauth-token",
    "antigravity-oauth-token-unified",
    "antigravity-oauth-token-unified-session",
];

pub(super) enum GoogleStorage {
    Single(PathBuf),
    UnifiedOrMixed,
}

impl Settings {
    pub(super) fn managed_google(&self) -> bool {
        self.mode == Mode::Managed && self.auth.method == "oauth-personal"
    }

    /// Only agy can interpret Unified sign-ins. Never guess which credential to
    /// give the usage command if several stores coexist.
    pub(super) fn google_storage(&self) -> Option<GoogleStorage> {
        let directory = self.profile.join("antigravity-acp");
        if !directory.symlink_metadata().ok()?.is_dir() {
            return None;
        }
        let mut storage = None;
        for name in GOOGLE_TOKEN_FILES {
            let path = directory.join(name);
            match path.symlink_metadata() {
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Ok(metadata) if metadata.is_file() && metadata.len() > 0 => {}
                _ => return None,
            }
            storage = Some(if name == "antigravity-oauth-token" {
                GoogleStorage::Single(path)
            } else {
                GoogleStorage::UnifiedOrMixed
            });
        }
        storage
    }

    /// The settings of instance `instance_id` with `config` and `environment` (its variables),
    /// on a server whose environment is `host` and whose state folder is `state_dir`.
    pub(crate) fn read(
        instance_id: &str,
        config: &Value,
        environment: &Value,
        host: &HashMap<String, String>,
        state_dir: &Path,
    ) -> Self {
        let text = |key: &str| config[key].as_str().unwrap_or_default().trim().to_owned();
        let environment = merge_instance_environment(environment, host);
        let home = PathBuf::from(host.get("HOME").cloned().unwrap_or_default());
        let user_home = user_home(&environment, &home);
        let gemini_home = match environment.get("GEMINI_HOME").map(|home| home.trim()) {
            Some(home) if !home.is_empty() => PathBuf::from(home),
            _ => user_home.join(".gemini"),
        };
        let (profile, runtime_temp) = instance_directories(state_dir, instance_id);
        Self {
            mode: if config["setupMode"] == "existing" {
                Mode::Existing
            } else {
                Mode::Managed
            },
            auth: AuthConfig {
                method: config["authMethod"]
                    .as_str()
                    .unwrap_or("oauth-personal")
                    .to_owned(),
                // The registry filled a saved key in; a reference it could not read stays empty.
                api_key: config["apiKey"].as_str().unwrap_or_default().to_owned(),
                gcp_project: text("gcpProject"),
                gcp_location: text("gcpLocation"),
            },
            binary_path: expand_home_path(&text("binaryPath"), &home),
            environment,
            user_home,
            gemini_home,
            profile,
            runtime_temp,
        }
    }

    /// Where a managed profile remembers the modes its last session offered.
    pub(crate) fn runtime_modes_path(&self) -> PathBuf {
        self.profile.join("tern-runtime-modes.json")
    }

    /// The modes remembered for this sign-in method.
    pub(crate) fn remembered_modes(&self) -> Option<Vec<String>> {
        let saved = std::fs::read_to_string(self.runtime_modes_path())
            // Where they were before #910.
            .or_else(|_| std::fs::read_to_string(self.profile.join("t3-runtime-modes.json")))
            .ok()?;
        let saved: Value = serde_json::from_str(&saved).ok()?;
        if saved["authMethod"] != self.auth.method.as_str() {
            return None;
        }
        saved["modes"]
            .as_array()?
            .iter()
            .map(|mode| mode.as_str().map(str::to_owned))
            .collect()
    }

    /// Saves the modes a session offered, written whole.
    pub(crate) fn remember_modes(&self, modes: &Value) {
        let path = self.runtime_modes_path();
        let contents = json!({ "authMethod": self.auth.method, "modes": modes }).to_string();
        let written = (|| {
            let parent = path.parent().unwrap_or(Path::new("."));
            std::fs::create_dir_all(parent)?;
            let temporary =
                parent.join(format!(".tern-runtime-modes.{}.tmp", uuid::Uuid::new_v4()));
            std::fs::write(&temporary, contents)?;
            std::fs::rename(&temporary, &path)
        })();
        if written.is_err() {
            tracing::warn!("Could not save Antigravity permission modes.");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_managed_profile_sits_where_the_bridge_kept_it() {
        let (profile, temp) = instance_directories(Path::new("/base/userdata"), "antigravity");
        // `sha256("antigravity")`, as `resolveAntigravityInstanceDirectories` hashes it.
        let key = "ac0a3dfd6dddb20962cecff6ee5fe65e19d3923be20e52c5ab52ff877f7e4c32";
        assert_eq!(instance_key("antigravity"), key);
        assert_eq!(
            profile,
            PathBuf::from(format!("/base/userdata/providers/antigravity/{key}"))
        );
        assert_eq!(
            temp,
            PathBuf::from("/base/userdata/antigravity-tmp/ac0a3dfd6ddd")
        );
        assert_ne!(instance_key("Antigravity"), key);
    }
}
