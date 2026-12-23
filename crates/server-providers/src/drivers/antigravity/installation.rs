//! The agy runtime an Antigravity instance runs (`AntigravityInstallation.ts`, one per server):
//! the executable a setting names, tern's managed release, or `agy` on `PATH`, and the leases
//! sessions hold on a managed release so it is not removed under them.
//!
//! A managed release lives in `<base>/tools/antigravity-acp/<platform>-<arch>/versions/<id>`,
//! with `active.json` naming the one in use and a record of what was installed beside the
//! executable. A record that disagrees with the file on disk refuses the release.

pub(crate) mod lock;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};

use serde_json::Value;
use tern_server_acp_antigravity::local::resolve_command_path;

use crate::manifest::Manifest;

const RECORD_MAX_BYTES: u64 = 8 * 1024;
pub(crate) const RELEASE_RECORD: &str = ".install-complete.json";

/// A failed installation step (`AntigravityInstallationError`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InstallError {
    pub operation: String,
    pub detail: String,
}

impl InstallError {
    pub(crate) fn new(operation: &str, detail: &str) -> Self {
        Self {
            operation: operation.to_owned(),
            detail: detail.to_owned(),
        }
    }
}

/// Where an executable came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Source {
    Override,
    Managed,
    Path,
}

/// The executable an instance runs (`AntigravityExecutable`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Executable {
    pub path: PathBuf,
    pub source: Source,
    /// Known for a managed release only.
    pub version: Option<String>,
    pub release_directory: Option<PathBuf>,
}

/// Node's names for this platform and processor.
pub(crate) fn platform() -> (&'static str, &'static str) {
    let os = match std::env::consts::OS {
        "macos" => "darwin",
        "windows" => "win32",
        other => other,
    };
    let arch = match std::env::consts::ARCH {
        "aarch64" => "arm64",
        "x86_64" => "x64",
        other => other,
    };
    (os, arch)
}

/// `isAntigravityCli`: a name agy is installed under.
fn is_agy(candidates: &[&Path]) -> bool {
    #[expect(
        clippy::expect_used,
        reason = "the fixed pattern anchors two literal names and an optional escaped dot followed by one of three literal extensions"
    )]
    static NAME: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?i)^(?:agy|antigravity)(?:\.(?:exe|cmd|bat))?$")
            .expect("the pattern compiles")
    });
    candidates.iter().any(|candidate| {
        candidate
            .file_name()
            .is_some_and(|name| NAME.is_match(&name.to_string_lossy()))
    })
}

fn is_symlink(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|info| info.file_type().is_symlink())
}

/// `executableFile`: a file this user may run, of `bytes` when given.
fn executable_file(path: &Path, bytes: Option<u64>) -> bool {
    std::fs::metadata(path).is_ok_and(|info| {
        info.is_file() && bytes.is_none_or(|bytes| info.len() == bytes) && runnable(&info)
    })
}

#[cfg(unix)]
fn runnable(info: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    info.permissions().mode() & 0o111 != 0
}

#[cfg(not(unix))]
fn runnable(_info: &std::fs::Metadata) -> bool {
    true
}

/// The installation every Antigravity instance of the server shares.
pub(crate) struct Installation {
    pub managed: PathBuf,
    pub executable_name: &'static str,
    pub supported: bool,
    manifest: Arc<Manifest>,
    /// Sessions on each managed release.
    leases: Mutex<HashMap<PathBuf, usize>>,
    /// Resolve, install, activate and remove one at a time in this process.
    pub gate: tokio::sync::Mutex<()>,
    pub me: Weak<Installation>,
}

/// A session's hold on a managed release, released when dropped.
pub(crate) struct ReleaseLease {
    installation: Weak<Installation>,
    directory: PathBuf,
}

impl Drop for ReleaseLease {
    fn drop(&mut self) {
        let Some(installation) = self.installation.upgrade() else {
            return;
        };
        let mut leases = installation.lock_leases();
        if let Some(count) = leases.get_mut(&self.directory) {
            *count -= 1;
            if *count == 0 {
                leases.remove(&self.directory);
            }
        }
    }
}

impl Installation {
    pub(crate) fn new(base_dir: &Path, manifest: Arc<Manifest>) -> Arc<Self> {
        let (os, arch) = platform();
        let supported =
            matches!(os, "darwin" | "linux" | "win32") && matches!(arch, "x64" | "arm64");
        Arc::new_cyclic(|me| Self {
            managed: base_dir
                .join("tools")
                .join("antigravity-acp")
                .join(format!("{os}-{arch}")),
            executable_name: if cfg!(windows) {
                "agy.exe"
            } else {
                "antigravity"
            },
            supported,
            manifest,
            leases: Mutex::new(HashMap::new()),
            gate: tokio::sync::Mutex::new(()),
            me: me.clone(),
        })
    }

    fn lock_leases(&self) -> std::sync::MutexGuard<'_, HashMap<PathBuf, usize>> {
        self.leases
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Whether a session holds release `directory`, or any release when none is named.
    pub(crate) fn leased(&self, directory: Option<&Path>) -> bool {
        let leases = self.lock_leases();
        directory.map_or(!leases.is_empty(), |directory| {
            leases.contains_key(directory)
        })
    }

    pub(crate) fn versions(&self) -> PathBuf {
        self.managed.join("versions")
    }

    pub(crate) fn active_path(&self) -> PathBuf {
        self.managed.join("active.json")
    }

    /// `compatibility`: how this server rates agy at `version`.
    pub(crate) fn compatibility(&self, version: &str) -> Option<Value> {
        self.manifest.compatibility("antigravity", Some(version))
    }

    /// `isWithdrawn`.
    pub(crate) fn withdrawn(&self, version: &str) -> bool {
        self.compatibility(version).is_some_and(|rating| {
            matches!(rating["status"].as_str(), Some("broken" | "unsupported"))
        })
    }

    pub(crate) fn symlinked_root(&self) -> bool {
        is_symlink(&self.managed) || is_symlink(&self.versions())
    }

    /// `inspectRelease`: the release `id` as its record and file show it, or why it cannot run.
    pub(crate) fn inspect(&self, id: &str) -> Result<Executable, InstallError> {
        let incomplete = || {
            InstallError::new(
                "resolve",
                "The managed Antigravity runtime is incomplete. Reinstall it.",
            )
        };
        let invalid = || {
            InstallError::new(
                "resolve",
                "The managed runtime record is invalid. Reinstall Antigravity.",
            )
        };
        let directory = self.versions().join(id);
        if self.symlinked_root() || is_symlink(&directory) || !directory.is_dir() {
            return Err(incomplete());
        }
        let record_path = directory.join(RELEASE_RECORD);
        if is_symlink(&record_path) {
            return Err(incomplete());
        }
        let info = std::fs::metadata(&record_path).map_err(|_| incomplete())?;
        if !info.is_file() || info.len() > RECORD_MAX_BYTES {
            return Err(invalid());
        }
        let record: Value = match std::fs::read_to_string(&record_path) {
            Ok(text) => serde_json::from_str(&text).map_err(|_| invalid())?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Err(incomplete());
            }
            Err(_) => return Err(invalid()),
        };
        let (Some(release), Some(version), Some(name), Some(bytes)) = (
            record["releaseId"].as_str().filter(|id| is_release_id(id)),
            record["version"].as_str(),
            record["executable"]["name"].as_str(),
            record["executable"]["bytes"].as_f64(),
        ) else {
            return Err(invalid());
        };
        if release == id && name != self.executable_name {
            return Err(InstallError::new(
                "resolve",
                &format!(
                    "Antigravity {version} predates the Antigravity CLI and no longer works with this tern release. Update it in Antigravity setup."
                ),
            ));
        }
        let safe = bytes.fract() == 0.0 && bytes > 0.0 && bytes <= 9_007_199_254_740_991.0;
        if release != id || !safe || version.trim().is_empty() {
            return Err(incomplete());
        }
        let path = directory.join(name);
        if is_symlink(&path) || !executable_file(&path, None) {
            return Err(incomplete());
        }
        if !executable_file(&path, Some(bytes as u64)) {
            return Err(InstallError::new(
                "resolve",
                "The managed Antigravity runtime changed on disk. Reinstall it in Antigravity setup.",
            ));
        }
        Ok(Executable {
            path,
            source: Source::Managed,
            version: Some(version.to_owned()),
            release_directory: Some(directory),
        })
    }

    /// The release `active.json` names.
    pub(crate) fn active_release(&self) -> Result<Option<String>, InstallError> {
        let active = self.active_path();
        if !active.exists() {
            return Ok(None);
        }
        if self.symlinked_root() {
            return Err(InstallError::new(
                "resolve",
                "The managed Antigravity directory is a symbolic link. Remove it and reinstall.",
            ));
        }
        let invalid = || {
            InstallError::new(
                "resolve",
                "The managed runtime record is invalid. Reinstall Antigravity.",
            )
        };
        let info = std::fs::metadata(&active).map_err(|_| invalid())?;
        if !info.is_file() || info.len() > RECORD_MAX_BYTES {
            return Err(invalid());
        }
        let record: Value = std::fs::read_to_string(&active)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .ok_or_else(invalid)?;
        record["releaseId"]
            .as_str()
            .filter(|id| is_release_id(id))
            .map(|id| Some(id.to_owned()))
            .ok_or_else(invalid)
    }

    /// Whether `path` is a release's executable in `versions/`.
    fn in_versions(&self, path: &Path) -> bool {
        let Ok(versions) = tern_server_paths::canonicalize(self.versions()) else {
            return false;
        };
        path.parent().is_some_and(|directory| {
            directory.parent() == Some(versions.as_path())
                && directory
                    .file_name()
                    .is_some_and(|name| is_release_id(&name.to_string_lossy()))
        })
    }

    /// `fromExternal`: a candidate as an executable, a managed release's when it is one.
    fn external(
        &self,
        candidate: &Path,
        source: Source,
    ) -> Result<Option<Executable>, InstallError> {
        if !executable_file(candidate, None) {
            return Ok(None);
        }
        let real = tern_server_paths::canonicalize(candidate).map_err(|_| unreadable())?;
        if self.in_versions(&real) {
            let id = real
                .parent()
                .and_then(Path::file_name)
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            return self.inspect(&id).map(|executable| {
                Some(Executable {
                    source,
                    ..executable
                })
            });
        }
        // Version managers' shims dispatch by the name they are run as, so the link stays.
        Ok(is_agy(&[candidate, &real]).then(|| Executable {
            path: candidate.to_path_buf(),
            source,
            version: None,
            release_directory: None,
        }))
    }

    /// `findVerifiedExternal`: the first candidate that is agy outside `versions/`, read without
    /// the lock so a managed repair does not hold up an unrelated executable.
    fn verified_external(&self, candidates: &[PathBuf], source: Source) -> Option<Executable> {
        for candidate in candidates {
            if !executable_file(candidate, None) {
                continue;
            }
            let real = tern_server_paths::canonicalize(candidate).ok()?;
            if self.in_versions(&real) {
                return None;
            }
            if is_agy(&[candidate, &real]) {
                return Some(Executable {
                    path: candidate.clone(),
                    source,
                    version: None,
                    release_directory: None,
                });
            }
        }
        None
    }

    /// `resolveUnlocked`.
    pub(crate) fn resolve_unlocked(
        &self,
        binary_path: &str,
        environment: &HashMap<String, String>,
    ) -> Result<Executable, InstallError> {
        if !binary_path.is_empty() {
            for candidate in candidates(binary_path, environment) {
                if let Some(selected) = self.external(&candidate, Source::Override)? {
                    return Ok(selected);
                }
            }
            return Err(InstallError::new(
                "resolve",
                "The custom Antigravity executable is missing or not executable, or it is not the agy CLI.",
            ));
        }
        if let Some(active) = self.active_release()? {
            let installed = self.inspect(&active)?;
            let version = installed.version.clone().unwrap_or_default();
            if self.withdrawn(&version) {
                return Err(InstallError::new(
                    "resolve",
                    &format!(
                        "Antigravity {version} no longer works with this tern release. Update it in Antigravity setup."
                    ),
                ));
            }
            return Ok(installed);
        }
        for candidate in candidates("agy", environment) {
            if let Some(selected) = self.external(&candidate, Source::Path)? {
                return Ok(selected);
            }
        }
        let (os, arch) = platform();
        Err(InstallError::new(
            "resolve",
            &if self.supported {
                "Antigravity ACP runtime is not installed. Install it in this environment's provider settings or set a custom ACP executable path. The Antigravity app, IDE, and CLI are separate installations.".to_owned()
            } else {
                format!(
                    "Google does not publish an Antigravity runtime for {os}-{arch}. Use a supported environment or a custom executable."
                )
            },
        ))
    }

    /// `resolve`: the executable `binary_path` (trimmed, `~` expanded) names, else the active
    /// managed release, else `agy` on the instance's `PATH`.
    pub(crate) async fn resolve(
        &self,
        binary_path: &str,
        environment: &HashMap<String, String>,
    ) -> Result<Executable, InstallError> {
        if !binary_path.is_empty()
            && let Some(external) =
                self.verified_external(&candidates(binary_path, environment), Source::Override)
        {
            return Ok(external);
        }
        if !self.managed.exists() {
            return self.resolve_unlocked(binary_path, environment);
        }
        let locked = match lock::lock(&self.managed, "resolve").await {
            Ok(held) => {
                let found = self.resolve_unlocked(binary_path, environment);
                drop(held);
                found
            }
            Err(error) => Err(error),
        };
        if locked.is_err()
            && binary_path.is_empty()
            && !self.active_path().exists()
            && let Some(external) =
                self.verified_external(&candidates("agy", environment), Source::Path)
        {
            return Ok(external);
        }
        locked
    }

    /// `acquire`: [`Installation::resolve`] under the installation's gate, with a lease on the
    /// managed release until the returned lease drops.
    pub(crate) async fn acquire(
        &self,
        binary_path: &str,
        environment: &HashMap<String, String>,
    ) -> Result<(Executable, Option<ReleaseLease>), InstallError> {
        let _gate = self.gate.lock().await;
        let executable = self.resolve(binary_path, environment).await?;
        let lease = executable.release_directory.clone().map(|directory| {
            *self.lock_leases().entry(directory.clone()).or_default() += 1;
            ReleaseLease {
                installation: self.me.clone(),
                directory,
            }
        });
        Ok((executable, lease))
    }
}

fn unreadable() -> InstallError {
    InstallError::new(
        "resolve",
        "Could not read the Antigravity installation. Reinstall it or set a custom executable path.",
    )
}

pub(crate) fn is_release_id(id: &str) -> bool {
    id.len() == 64
        && id
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

/// `commandCandidates`: a path as it is, or each `PATH` entry's match in order, so a match that
/// is not agy falls through to later entries.
fn candidates(command: &str, environment: &HashMap<String, String>) -> Vec<PathBuf> {
    let absolute = |path: PathBuf| std::path::absolute(&path).unwrap_or(path);
    if command.contains('/') || command.contains('\\') {
        return resolve_command_path(command, environment)
            .map(absolute)
            .into_iter()
            .collect();
    }
    let separator = if cfg!(windows) { ';' } else { ':' };
    let path = environment.get("PATH").cloned().unwrap_or_default();
    path.split(separator)
        .filter(|entry| !entry.is_empty())
        .filter_map(|entry| {
            let mut single = environment.clone();
            single.insert("PATH".into(), entry.to_owned());
            resolve_command_path(command, &single).map(absolute)
        })
        .collect()
}

#[cfg(test)]
#[test]
fn fixed_regex_recognizes_only_complete_cli_basenames() {
    for name in ["agy", "Antigravity.EXE", "agy.cmd", "AGY.BAT"] {
        assert!(is_agy(&[&Path::new("synthetic").join(name)]), "{name}");
    }
    for name in [
        "my-agy",
        "agy.exe.bak",
        "agyXexe",
        "antigravity.sh",
        "agy\n",
    ] {
        assert!(!is_agy(&[&Path::new("synthetic").join(name)]), "{name}");
    }
    assert!(!is_agy(&[Path::new("agy/tool")]));
    assert!(is_agy(&[Path::new("tool"), Path::new("agy")]));
}

// A fake `agy` shell script and links stand in for an installation, which
// Windows finds with #1219.
#[cfg(test)]
#[cfg(unix)]
mod tests;
