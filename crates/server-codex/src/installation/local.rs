//! A compatible Codex already on the server's PATH can be used in place of a
//! managed download. Probe the invoked path so version managers keep their shim name.
use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File, Metadata};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, SystemTime};

use tern_server_paths::access::{self, Identity};
use tern_server_paths::programs;
use tokio::process::Command;
use tokio::sync::Mutex;

use super::{Executable, Target, blocking, probe_output};

pub struct LocalCodex {
    directory: PathBuf,
    path: OsString,
    /// How long it may take to say what it is.
    timeout: Duration,
    last: Mutex<Option<(Candidate, Executable)>>,
}

#[derive(PartialEq, Eq)]
struct Candidate {
    invoked: PathBuf,
    real: PathBuf,
    modified: Option<SystemTime>,
    size: u64,
    identity: Option<Identity>,
    launcher: bool,
}

impl LocalCodex {
    pub fn new(base_dir: &Path, environment: &HashMap<String, String>, timeout: Duration) -> Self {
        Self {
            directory: base_dir.join("tools").join("codex"),
            path: environment
                .get("PATH")
                .map(OsString::from)
                .unwrap_or_default(),
            timeout,
            last: Mutex::new(None),
        }
    }

    /// Recheck compatibility even for an unchanged native executable. Launchers
    /// are always reprobed because their selected package can change independently.
    pub async fn resolve(&self, supported: impl FnOnce(&str) -> bool) -> Option<Executable> {
        let mut last = self.last.lock().await;
        let path = self.path.clone();
        let directory = self.directory.clone();
        let target = Target::current()?;
        let candidate = blocking(move || Ok(find(&path, &directory, target)))
            .await
            .ok()??;
        if let Some((previous, executable)) = last.as_ref()
            && previous == &candidate
            && !candidate.launcher
        {
            return supported(&executable.version).then(|| executable.clone());
        }
        let path = &self.path;
        let home = blocking(|| Ok(tempfile::tempdir()?)).await.ok()?;
        let command = || {
            let mut command = Command::new(&candidate.invoked);
            command
                .env_clear()
                .env("PATH", path)
                .current_dir(home.path());
            command
        };
        let timeout = self.timeout;
        let version = tokio::time::timeout(timeout, async {
            let output = probe_output(
                command().arg("--version").stdout(Stdio::piped()),
                home.path(),
                timeout,
            )
            .await
            .ok()?;
            let version = output.trim().strip_prefix("codex-cli ")?;
            let parsed = semver::Version::parse(version).ok()?;
            if !parsed.pre.is_empty() || !parsed.build.is_empty() {
                return None;
            }
            probe_output(
                command()
                    .args(["app-server", "--help"])
                    .stdout(Stdio::null()),
                home.path(),
                timeout,
            )
            .await
            .ok()?;
            Some(version.to_owned())
        })
        .await
        .ok()??;
        let executable = Executable {
            path: candidate.invoked.clone(),
            version,
        };
        let compatible = supported(&executable.version);
        if !candidate.launcher {
            *last = Some((candidate, executable.clone()));
        }
        compatible.then_some(executable)
    }
}

fn find(path: &OsStr, managed_directory: &Path, target: Target) -> Option<Candidate> {
    let names = programs::file_names("codex");
    let (invoked, metadata) = std::env::split_paths(path)
        .filter(|directory| directory.is_absolute())
        .flat_map(|directory| names.iter().map(move |name| directory.join(name)))
        .find_map(|path| {
            let metadata = fs::metadata(&path).ok()?;
            runnable(&metadata).then_some((path, metadata))
        })?;

    let real = fs::canonicalize(&invoked).ok()?;
    let managed =
        fs::canonicalize(managed_directory).unwrap_or_else(|_| managed_directory.to_owned());
    if real.starts_with(managed) {
        return None;
    }
    let launcher = is_launcher(&real, target);
    if !launcher {
        let host = real.with_file_name(target.executable("codex-code-mode-host"));
        if !fs::metadata(host).is_ok_and(|host| runnable(&host)) {
            return None;
        }
    }
    Some(Candidate {
        invoked,
        modified: metadata.modified().ok(),
        size: metadata.len(),
        identity: access::identity_at(&real).ok(),
        real,
        launcher,
    })
}

fn is_launcher(real: &Path, target: Target) -> bool {
    let name = real.file_stem().and_then(OsStr::to_str).unwrap_or_default();
    if ["volta-shim", "mise", "aqua-proxy"]
        .iter()
        .any(|launcher| name.eq_ignore_ascii_case(launcher))
    {
        return true;
    }
    if target.windows() {
        // npm puts a batch file on `PATH`.
        let batch = |extension: &OsStr| {
            ["bat", "cmd"]
                .iter()
                .any(|known| extension.eq_ignore_ascii_case(known))
        };
        if real.extension().is_some_and(batch) {
            return true;
        }
        return ["bunx", "shim"].iter().any(|suffix| {
            fs::metadata(real.with_extension(suffix))
                .is_ok_and(|info| info.is_file() && info.len() != 0)
        });
    }
    let mut header = [0; 2];
    File::open(real)
        .and_then(|mut file| file.read_exact(&mut header))
        .is_ok()
        && header == *b"#!"
}

pub(super) fn runnable(metadata: &Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o111 == 0 {
            return false;
        }
    }
    metadata.is_file() && metadata.len() != 0
}

#[cfg(test)]
mod tests;
