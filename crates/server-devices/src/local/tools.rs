//! Versioned npm installations shared with the bridge. Publish a completed staging directory
//! atomically, and keep versions still used by another server or device tool.

use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::{Duration, SystemTime};

use regex::Regex;
use serde_json::{Value, json};

use crate::host::{DeviceTool, HostResult, ToolVersion, ToolVersions, operation};
use crate::hub::{HubCommands, ProcessLimits};
use crate::process::Processes;

pub(crate) const HUB_VERSION: &str = "0.26.1";
pub(crate) const AGENT_VERSION: &str = "0.21.41";
const INSTALL_TIMEOUT: Duration = Duration::from_secs(600);

#[derive(Clone, Copy)]
struct Spec {
    name: &'static str,
    version: &'static str,
    entry: &'static str,
}

impl From<DeviceTool> for Spec {
    fn from(tool: DeviceTool) -> Self {
        match tool {
            DeviceTool::Hub => Self {
                name: "expo-device-hub",
                version: HUB_VERSION,
                entry: "dist/server/cli.mjs",
            },
            DeviceTool::Agent => Self {
                name: "agent-device",
                version: AGENT_VERSION,
                entry: "bin/agent-device.mjs",
            },
        }
    }
}

impl Spec {
    fn entry_at(self, install_dir: &Path) -> PathBuf {
        install_dir
            .join("node_modules")
            .join(self.name)
            .join(self.entry)
    }

    fn complete(self, directory: &Path, version: &str) -> bool {
        directory.symlink_metadata().is_ok_and(|file| file.is_dir())
            && fs::read_to_string(directory.join(".install-complete"))
                .is_ok_and(|done| done.trim() == version)
            && self.entry_at(directory).is_file()
    }
}

#[derive(Clone)]
pub(crate) struct Tools {
    root: PathBuf,
}

impl Tools {
    pub fn new(base: &Path) -> Self {
        Self {
            root: base.join("tools"),
        }
    }

    pub fn installed(&self, tool: DeviceTool) -> bool {
        let spec = Spec::from(tool);
        spec.complete(&self.root.join(spec.name).join(spec.version), spec.version)
    }

    pub fn versions(&self, hub_running: bool) -> io::Result<ToolVersions> {
        let inspect = |tool: DeviceTool, running: bool| {
            let spec = Spec::from(tool);
            let mut versions: Vec<_> = self
                .versions_of(spec)?
                .into_iter()
                .map(|(version, _, _)| version)
                .collect();
            versions.sort();
            Ok::<_, io::Error>(ToolVersion {
                required_version: spec.version.into(),
                installed_versions: versions,
                running_version: running.then(|| spec.version.into()),
            })
        };
        Ok(ToolVersions {
            hub: inspect(DeviceTool::Hub, hub_running)?,
            agent: inspect(DeviceTool::Agent, false)?,
        })
    }

    pub async fn ensure(&self, tool: DeviceTool, processes: &Processes) -> HostResult<PathBuf> {
        let spec = Spec::from(tool);
        let parent = self.root.join(spec.name);
        let installed = parent.join(spec.version);
        if spec.complete(&installed, spec.version) {
            return Ok(spec.entry_at(&installed));
        }
        let _guard = Maintenance::acquire(&self.root)
            .await
            .map_err(|_| install_error("Could not lock the device tool directory."))?;
        if spec.complete(&installed, spec.version) {
            return Ok(spec.entry_at(&installed));
        }
        fs::create_dir_all(&parent)
            .map_err(|_| install_error("Could not prepare the device tool directory."))?;
        remove_incomplete(&installed)
            .map_err(|_| install_error("Could not replace the incomplete device tool install."))?;
        let staging = tempfile::Builder::new()
            .prefix(".staging-")
            .tempdir_in(&parent)
            .map_err(|_| install_error("Could not prepare the staging directory."))?;
        let package = format!("{}@{}", spec.name, spec.version);
        let args = [
            OsStr::new("install"),
            OsStr::new("--prefix"),
            staging.path().as_os_str(),
            OsStr::new("--no-fund"),
            OsStr::new("--no-audit"),
            OsStr::new(&package),
        ];
        let limits = || ProcessLimits {
            timeout: INSTALL_TIMEOUT,
            max_output_bytes: 2 * 1024 * 1024,
        };
        let result = match processes.capture(OsStr::new("npm"), &args, limits()).await {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let mut fallback = vec!["--package=npm@11", "dlx", "npm"]
                    .into_iter()
                    .map(OsStr::new)
                    .collect::<Vec<_>>();
                fallback.extend_from_slice(&args);
                processes
                    .capture(OsStr::new("pnpm"), &fallback, limits())
                    .await
            }
            result => result,
        };
        match result {
            Ok(output) if output.code == 0 => {}
            Ok(output) => {
                let mut error =
                    install_error("The package manager did not install the device tool.");
                error["exitCode"] = json!(output.code);
                return Err(error);
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Err(operation(
                    "update device tool",
                    "package_manager_missing",
                    json!("npm was not found."),
                ));
            }
            Err(_) => {
                return Err(install_error(
                    "The package manager could not finish installing the device tool.",
                ));
            }
        }
        // npm's stdout/stderr can include registry credentials. The wire gets only the category.
        if !spec.entry_at(staging.path()).is_file() {
            return Err(install_error(
                "The installed device tool is missing its entry point.",
            ));
        }
        fs::write(
            staging.path().join(".install-complete"),
            format!("{}\n", spec.version),
        )
        .map_err(|_| install_error("Could not record the completed device tool install."))?;
        let (staged, destination) = (staging.path().to_owned(), installed.clone());
        let moved = tokio::task::spawn_blocking(move || {
            tern_server_paths::move_folder(&staged, &destination)
        });
        if !matches!(moved.await, Ok(Ok(()))) && !spec.complete(&installed, spec.version) {
            return Err(install_error("Could not publish the device tool install."));
        }
        Ok(spec.entry_at(&installed))
    }

    pub async fn prune(&self, tool: DeviceTool, processes: &Processes) {
        let Ok(_guard) = Maintenance::acquire(&self.root).await else {
            return;
        };
        let spec = Spec::from(tool);
        if !self.installed(tool) {
            return;
        }
        let scan = processes
            .run(
                "ps",
                &["-ax", "-o", "command="],
                ProcessLimits {
                    timeout: Duration::from_secs(10),
                    max_output_bytes: 8 * 1024 * 1024,
                },
            )
            .await;
        let Ok(scan) = scan else { return };
        if scan.code != 0 || scan.stdout.is_empty() {
            return;
        }
        let Ok(mut versions) = self.versions_of(spec) else {
            return;
        };
        versions.retain(|(version, _, _)| version != spec.version);
        versions.sort_by(|left, right| right.2.cmp(&left.2).then_with(|| right.0.cmp(&left.0)));
        for (_, directory, _) in versions.into_iter().skip(1) {
            let reference = format!("{}/", directory.display());
            let canonical = directory
                .canonicalize()
                .ok()
                .map(|path| format!("{}/", path.display()));
            if scan.stdout.contains(&reference)
                || canonical.is_some_and(|path| scan.stdout.contains(&path))
            {
                continue;
            }
            let _ = tokio::fs::remove_dir_all(directory).await;
        }
    }

    fn versions_of(&self, spec: Spec) -> io::Result<Vec<(String, PathBuf, SystemTime)>> {
        static VERSION: LazyLock<Result<Regex, regex::Error>> =
            LazyLock::new(|| Regex::new(r"^[0-9]+\.[0-9]+\.[0-9]+(?:-[a-zA-Z0-9.-]+)?$"));
        let pattern = VERSION
            .as_ref()
            .map_err(|_| io::Error::other("Invalid device version pattern."))?;
        let entries = match fs::read_dir(self.root.join(spec.name)) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        let mut versions = Vec::new();
        for entry in entries {
            let entry = entry?;
            let name = entry.file_name();
            if let Some(version) = name.to_str().filter(|name| pattern.is_match(name))
                && spec.complete(&entry.path(), version)
            {
                let written = fs::metadata(entry.path().join(".install-complete"))?.modified()?;
                versions.push((version.into(), entry.path(), written));
            }
        }
        Ok(versions)
    }
}

fn install_error(detail: &str) -> Value {
    operation("update device tool", "command_failed", json!(detail))
}

fn remove_incomplete(path: &Path) -> io::Result<()> {
    match path.symlink_metadata() {
        Ok(entry) if entry.is_dir() => fs::remove_dir_all(path),
        Ok(_) => fs::remove_file(path),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

/// Compatible with the bridge's populated-directory maintenance lock. The filename belongs only
/// to this acquisition, so removing a stale owner's file cannot remove a replacement's marker.
struct Maintenance {
    directory: PathBuf,
    owner: PathBuf,
}

impl Maintenance {
    async fn acquire(root: &Path) -> io::Result<Self> {
        fs::create_dir_all(root)?;
        let candidate = tempfile::Builder::new()
            .prefix(".maintenance-candidate-")
            .tempdir_in(root)?;
        let pid = std::process::id();
        let nonce = candidate
            .path()
            .file_name()
            .ok_or_else(|| io::Error::other("Invalid device maintenance directory."))?
            .to_string_lossy();
        let file = format!("{pid}.{nonce}.json");
        fs::write(
            candidate.path().join(&file),
            json!({ "pid": pid }).to_string(),
        )?;
        let directory = root.join(".maintenance-lock");
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        loop {
            match fs::rename(candidate.path(), &directory) {
                Ok(()) => {
                    return Ok(Self {
                        owner: directory.join(file),
                        directory,
                    });
                }
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::AlreadyExists
                            | io::ErrorKind::DirectoryNotEmpty
                            | io::ErrorKind::PermissionDenied
                    ) =>
                {
                    remove_dead_owner(&directory);
                }
                Err(error) => return Err(error),
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(io::ErrorKind::TimedOut.into());
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
}

impl Drop for Maintenance {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.owner);
        let _ = fs::remove_dir(&self.directory);
    }
}

fn remove_dead_owner(directory: &Path) {
    if !directory
        .symlink_metadata()
        .is_ok_and(|entry| entry.is_dir())
    {
        return;
    }
    if let Ok(entries) = fs::read_dir(directory) {
        let mut entries = entries.flatten();
        if let Some(owner) = entries.next()
            && entries.next().is_none()
            && owner.file_type().is_ok_and(|entry| entry.is_file())
            && let Ok(text) = fs::read_to_string(owner.path())
            && let Ok(value) = serde_json::from_str::<Value>(&text)
            && let Some(pid) = value["pid"]
                .as_i64()
                .and_then(|pid| i32::try_from(pid).ok())
                .filter(|pid| *pid > 0)
            && dead_process(pid)
        {
            let _ = fs::remove_file(owner.path());
        }
    }
    let _ = fs::remove_dir(directory);
}

fn dead_process(pid: i32) -> bool {
    #[cfg(unix)]
    {
        nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), None)
            == Err(nix::errno::Errno::ESRCH)
    }
    #[cfg(windows)]
    {
        u32::try_from(pid).is_ok_and(super::hub::gone)
    }
}
