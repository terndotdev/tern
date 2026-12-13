//! Which transcript folders the provider instances name, and which instances still wait for
//! the user to allow reading them (`usageInstances`, `accessRequests` and the drivers'
//! `directories` in upstream).
//!
//! Only enabled instances count. One the user allowed (`usageAccess: "allowed"`) is read; one
//! nobody has answered for yet is listed as an access request with the folders it would read,
//! and nothing in them is read; one the user refused is left alone.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde_json::Value;
use tern_protocol::usage::UsageAccessRequest;
use tern_server_provider::instance_environment::{expand_home_path, merge_instance_environment};

use crate::transcript::Format;

/// A provider instance as the settings and the registry's defaults make it.
#[derive(Debug, Clone)]
pub struct Instance {
    pub id: String,
    /// The settings entry: `driver`, `config`, `environment` and `usageAccess`.
    pub entry: Value,
    pub enabled: bool,
}

/// Where the instances' transcripts are.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
pub struct Folder {
    pub format: Format,
    pub dir: PathBuf,
}

/// The folders to read and the instances to ask about.
#[derive(Debug, Default, PartialEq)]
pub struct Resolved {
    pub folders: Vec<Folder>,
    /// Antigravity's conversations folders, read together.
    pub antigravity: Vec<PathBuf>,
    pub access_requests: Vec<UsageAccessRequest>,
}

/// What the folders resolve against.
pub struct Host<'a> {
    pub home: &'a Path,
    pub cwd: &'a Path,
    /// The server's environment, which an instance's own variables override.
    pub environment: &'a HashMap<String, String>,
    /// The server's state folder (`<base>/userdata`), where tern keeps Antigravity profiles.
    pub state_dir: &'a Path,
}

/// The folders `instances` name, in order and each once.
pub fn resolve(instances: &[Instance], host: &Host<'_>) -> Resolved {
    let mut resolved = Resolved::default();
    let mut antigravity = Vec::new();
    for instance in instances.iter().filter(|instance| instance.enabled) {
        if instance.entry["driver"] == ANTIGRAVITY_DRIVER {
            match instance.entry["usageAccess"].as_str() {
                Some("allowed") => antigravity.push(instance),
                // Finding its folders would mean reading the profiles, so none are named.
                None => resolved.access_requests.push(UsageAccessRequest {
                    instance_id: instance.id.clone(),
                    driver: ANTIGRAVITY_DRIVER.into(),
                    provider: tern_protocol::usage::PROVIDER_ANTIGRAVITY.into(),
                    paths: Vec::new(),
                }),
                Some(_) => {}
            }
            continue;
        }
        let Some((format, dir)) = folder(&instance.entry, host) else {
            continue;
        };
        match instance.entry["usageAccess"].as_str() {
            Some("allowed") => {
                // A folder named twice, by two instances or through a link, is read once.
                let dir = std::fs::canonicalize(&dir).unwrap_or(dir);
                let folder = Folder { format, dir };
                if !resolved.folders.contains(&folder) {
                    resolved.folders.push(folder);
                }
            }
            None => resolved.access_requests.push(UsageAccessRequest {
                instance_id: instance.id.clone(),
                driver: instance.entry["driver"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
                provider: format.provider().to_owned(),
                paths: vec![dir.display().to_string()],
            }),
            Some(_) => {}
        }
    }
    resolved.antigravity = antigravity_folders(&antigravity, instances, host);
    resolved
}

const ANTIGRAVITY_DRIVER: &str = "antigravity";

/// `AntigravityUsage.scan`'s folders: the data folders of each allowed instance
/// (`ANTIGRAVITY_DATA_DIR`, comma-separated, else the CLI's and the IDE's under `~/.gemini`
/// and `~/.config`), each allowed instance's tern-managed profile, and the profiles of removed
/// or renamed instances, which keep their history; never the profile of an instance that is
/// off or not allowed. Each is its `conversations` folder when it has one.
fn antigravity_folders(
    allowed: &[&Instance],
    instances: &[Instance],
    host: &Host<'_>,
) -> Vec<PathBuf> {
    if allowed.is_empty() {
        return Vec::new();
    }
    let canonical = |path: PathBuf| std::fs::canonicalize(&path).unwrap_or(path);
    let mut roots = Vec::new();
    for instance in allowed {
        let environment =
            merge_instance_environment(&instance.entry["environment"], host.environment);
        let configured: Vec<String> = environment
            .get("ANTIGRAVITY_DATA_DIR")
            .map(|value| {
                value
                    .split(',')
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let data_roots: Vec<String> = if configured.is_empty() {
            [
                "antigravity",
                "antigravity-cli",
                "antigravity-ide",
                "antigravity-backup",
            ]
            .iter()
            .map(|name| host.home.join(".gemini").join(name))
            .chain([host.home.join(".config").join("antigravity")])
            .map(|path| path.display().to_string())
            .collect()
        } else {
            configured
        };
        for root in data_roots {
            let root = canonical(resolve_path(&expand_home_path(&root, host.home), host.cwd));
            if !roots.contains(&root) {
                roots.push(root);
            }
        }
    }
    let profiles = host.state_dir.join("providers").join(ANTIGRAVITY_DRIVER);
    for instance in allowed {
        roots.push(
            profiles
                .join(profile_key(&instance.id))
                .join("antigravity-acp"),
        );
    }
    let unread: Vec<PathBuf> = instances
        .iter()
        .filter(|instance| {
            instance.entry["driver"] == ANTIGRAVITY_DRIVER
                && !allowed.iter().any(|allowed| allowed.id == instance.id)
        })
        .map(|instance| profiles.join(profile_key(&instance.id)))
        .collect();
    if let Ok(entries) = std::fs::read_dir(&profiles) {
        let mut names: Vec<_> = entries.flatten().map(|entry| entry.file_name()).collect();
        names.sort();
        for name in names {
            let profile = profiles.join(name);
            if !unread.contains(&profile) {
                roots.push(profile.join("antigravity-acp"));
            }
        }
    }
    let mut folders = Vec::new();
    for root in roots {
        let root = canonical(root);
        let nested = root.join("conversations");
        let folder = canonical(if nested.exists() { nested } else { root });
        if !folders.contains(&folder) {
            folders.push(folder);
        }
    }
    folders
}

/// The folder name of an instance's tern-managed Antigravity profile: its id's SHA-256, as
/// `resolveAntigravityInstanceDirectories` names it.
fn profile_key(instance_id: &str) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(instance_id.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// The transcript folder an instance names, for the drivers whose usage tern reads.
fn folder(entry: &Value, host: &Host<'_>) -> Option<(Format, PathBuf)> {
    let config = &entry["config"];
    let environment = merge_instance_environment(&entry["environment"], host.environment);
    let variable = |name: &str| {
        environment
            .get(name)
            .map(|value| value.trim())
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
    };
    let home_path = config["homePath"].as_str().unwrap_or_default().trim();
    match entry["driver"].as_str()? {
        // `claudeUsageReader`: the configured home, else `CLAUDE_CONFIG_DIR`, else `~/.claude`.
        "claudeAgent" => {
            let home = if !home_path.is_empty() {
                expand_home_path(home_path, host.home)
            } else {
                variable("CLAUDE_CONFIG_DIR")
                    .unwrap_or_else(|| host.home.join(".claude").display().to_string())
            };
            Some((
                Format::Claude,
                resolve_path(&home, host.cwd).join("projects"),
            ))
        }
        // `codexUsageReader`: the shared home of `resolveCodexHomeLayout`, where `CODEX_HOME`
        // stands in for a blank home outside managed setup.
        "codex" => {
            let managed = config["setupMode"] == "managed";
            let home = match (home_path.is_empty(), variable("CODEX_HOME")) {
                (true, Some(environment_home)) if !managed => {
                    expand_home_path(&environment_home, host.home)
                }
                (true, _) => host.home.join(".codex").display().to_string(),
                (false, _) => expand_home_path(home_path, host.home),
            };
            Some((
                Format::Codex,
                resolve_path(&home, host.cwd).join("sessions"),
            ))
        }
        _ => None,
    }
}

/// `path.resolve`: `path` against `cwd`, without `.` and `..`.
fn resolve_path(path: &str, cwd: &Path) -> PathBuf {
    let path = Path::new(path);
    let joined = if path.is_absolute() {
        path.to_owned()
    } else {
        cwd.join(path)
    };
    let mut resolved = PathBuf::new();
    for part in joined.components() {
        match part {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                resolved.pop();
            }
            other => resolved.push(other.as_os_str()),
        }
    }
    resolved
}
