//! The server-owned Codex release directory. It uses the same records as the
//! existing installer so switching implementations does not require a reinstall.

mod archive;
mod local;
mod release;
mod service;
mod shadow;
pub use shadow::ShadowRuntime;

pub use local::LocalCodex;
pub use service::{InstallOffer, InstallState, Installer, Lease, Phase};

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

pub use release::{Release, Target};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use tempfile::{NamedTempFile, TempDir};
use tern_server_paths::move_folder;
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio::sync::Mutex;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("Could not read or write the managed Codex installation.")]
    Io(#[from] io::Error),
    #[error("The managed Codex installation record is invalid. Reinstall Codex.")]
    Record,
    #[error("The Codex download failed its size or SHA-256 check. Nothing was installed.")]
    Integrity,
    #[error("The Codex archive contains unsafe or unsupported entries.")]
    Archive,
    #[error("The downloaded Codex package does not match the expected release.")]
    Manifest,
    #[error("The managed Codex package is incomplete. Reinstall Codex.")]
    Incomplete,
    #[error("The downloaded Codex executable did not report the expected version.")]
    Probe,
    #[error(
        "The existing managed Codex release differs from the official package. Remove it and reinstall."
    )]
    Conflict,
    #[error("Could not download Codex. Try again.")]
    Download,
    #[error("Codex installation was cancelled.")]
    Cancelled,
    #[error("The Codex installation offer changed. Try again.")]
    OfferChanged,
    #[error("Codex is not installed in tern. Install it to continue.")]
    NotInstalled,
    #[error("Stop Codex sessions and sign-in flows before removing its managed runtime.")]
    InUse,
    #[error("Codex removal is already running.")]
    Removing,
    #[error(
        "A provider instance uses a custom path inside managed Codex. Clear that path before removing it."
    )]
    ProtectedPath,
    /// The shadow runtime checks owners and modes Windows does not have (#1219).
    #[error("Codex accounts that tern keeps apart are not available on Windows yet.")]
    ShadowsNotOnWindows,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Executable {
    pub path: PathBuf,
    pub version: String,
}

#[derive(Deserialize, Serialize)]
struct Active {
    version: String,
}

#[derive(Deserialize, Serialize)]
struct Complete {
    version: String,
    target: String,
    sha256: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Manifest {
    layout_version: u32,
    version: String,
    target: String,
    entrypoint: String,
}

pub struct Installation {
    directory: PathBuf,
    target: Target,
    gate: Arc<Mutex<()>>,
}

struct Staged {
    directory: TempDir,
    executable: Executable,
}

impl Installation {
    pub fn new(base_dir: &Path, target: Target) -> Self {
        Self {
            directory: base_dir.join("tools").join("codex"),
            target,
            gate: Arc::default(),
        }
    }

    /// Resolve an install left by either implementation. A missing active record
    /// means there is no installation. An incomplete record is reported separately.
    pub async fn active(&self) -> Result<Option<Executable>, Error> {
        let directory = self.directory.clone();
        let target = self.target;
        blocking(move || {
            let active: Active = match read_record(&directory.join("active.json")) {
                Ok(active) => active,
                Err(Error::Io(error)) if error.kind() == io::ErrorKind::NotFound => {
                    return Ok(None);
                }
                Err(error) => return Err(error),
            };
            let (_, executable) = completed(&directory, &active.version, target)?;
            Ok(Some(executable))
        })
        .await
    }

    /// Verify the archive, prepare and probe a fresh directory, then publish it.
    /// The legacy active install stays usable throughout staging and verification.
    pub async fn install_archive(
        &self,
        release: &Release,
        archive_path: PathBuf,
    ) -> Result<Executable, Error> {
        self.install_archive_with(release, archive_path, |_| Ok(()))
            .await
    }

    async fn install_archive_with(
        &self,
        release: &Release,
        archive_path: PathBuf,
        phase: impl Fn(Phase) -> Result<(), Error> + Send,
    ) -> Result<Executable, Error> {
        if release.target() != self.target {
            return Err(Error::Manifest);
        }
        let gate = self.gate.clone().lock_owned().await;
        let directory = self.directory.clone();
        let release = release.clone();
        let stage_dir = directory.clone();
        let descriptor = release.clone();
        phase(Phase::Extracting)?;
        let staged = blocking(move || stage(&stage_dir, &descriptor, &archive_path)).await?;
        phase(Phase::Verifying)?;
        let executable = executable_at(&directory.join(release.version()), &release);
        let to_probe = staged
            .as_ref()
            .map_or(&executable, |staged| &staged.executable);
        probe(to_probe).await?;
        phase(Phase::Activating)?;
        blocking(move || {
            // Keep the lock through activation even if the awaiting client disconnects.
            let _gate = gate;
            activate(&directory, &release, staged)
        })
        .await
    }
}

async fn blocking<T: Send + 'static>(
    task: impl FnOnce() -> Result<T, Error> + Send + 'static,
) -> Result<T, Error> {
    tokio::task::spawn_blocking(task)
        .await
        .map_err(io::Error::other)?
}

fn read_record<T: DeserializeOwned>(path: &Path) -> Result<T, Error> {
    let metadata = path.symlink_metadata()?;
    if !metadata.is_file() || metadata.len() > 8192 {
        return Err(Error::Record);
    }
    let mut contents = Vec::new();
    File::open(path)?.take(8193).read_to_end(&mut contents)?;
    if contents.len() > 8192 {
        return Err(Error::Record);
    }
    serde_json::from_slice(&contents).map_err(|_| Error::Record)
}

fn completed(root: &Path, version: &str, target: Target) -> Result<(Complete, Executable), Error> {
    if !release::valid_version(version) {
        return Err(Error::Record);
    }
    let directory = root.join(version);
    if !directory.symlink_metadata()?.is_dir() {
        return Err(Error::Record);
    }
    let record: Complete = read_record(&directory.join(".install-complete.json"))?;
    if record.version != version
        || record.target != target.as_str()
        || !release::valid_digest(&record.sha256)
    {
        return Err(Error::Record);
    }
    let executable = inspect(&directory, version, target)?;
    Ok((record, executable))
}

fn inspect(directory: &Path, version: &str, target: Target) -> Result<Executable, Error> {
    let manifest: Manifest = read_record(&directory.join("codex-package.json"))?;
    let exe = target.executable("codex");
    if manifest.layout_version != 1
        || manifest.version != version
        || manifest.target != target.as_str()
        || manifest.entrypoint != format!("bin/{exe}")
    {
        return Err(Error::Manifest);
    }
    for subdirectory in ["bin", "codex-path"] {
        if !directory
            .join(subdirectory)
            .symlink_metadata()
            .is_ok_and(|info| info.is_dir())
        {
            return Err(Error::Incomplete);
        }
    }
    for (parent, name) in [
        ("bin", "codex"),
        ("bin", "codex-code-mode-host"),
        ("codex-path", "rg"),
    ] {
        let file = directory.join(parent).join(target.executable(name));
        let info = file.symlink_metadata().map_err(|_| Error::Incomplete)?;
        if !info.is_file() || info.len() == 0 {
            return Err(Error::Incomplete);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if !target.windows() && info.permissions().mode() & 0o111 == 0 {
                return Err(Error::Incomplete);
            }
        }
    }
    Ok(Executable {
        path: directory.join("bin").join(exe),
        version: version.to_owned(),
    })
}

fn executable_at(directory: &Path, release: &Release) -> Executable {
    Executable {
        path: directory
            .join("bin")
            .join(release.target().executable("codex")),
        version: release.version().to_owned(),
    }
}

fn stage(directory: &Path, release: &Release, archive: &Path) -> Result<Option<Staged>, Error> {
    fs::create_dir_all(directory)?;
    let destination = directory.join(release.version());
    if destination.symlink_metadata().is_ok() {
        verify_existing(directory, release)?;
        return Ok(None);
    }
    let work = tempfile::Builder::new()
        .prefix(".install-")
        .tempdir_in(directory)?;
    if !archive.symlink_metadata()?.is_file() {
        return Err(Error::Integrity);
    }
    let verified = archive::verified(File::open(archive)?, work.path(), release)?;
    let runtime = work.path().join("runtime");
    fs::create_dir(&runtime)?;
    archive::extract(verified, &runtime)?;
    let executable = inspect(&runtime, release.version(), release.target())?;
    Ok(Some(Staged {
        directory: work,
        executable,
    }))
}

fn verify_existing(directory: &Path, release: &Release) -> Result<Executable, Error> {
    let (record, executable) = completed(directory, release.version(), release.target())?;
    if record.sha256 != release.sha256() {
        return Err(Error::Conflict);
    }
    Ok(executable)
}

fn activate(
    directory: &Path,
    release: &Release,
    staged: Option<Staged>,
) -> Result<Executable, Error> {
    let _exclusive = shadow::maintenance(directory)?;
    let destination = directory.join(release.version());
    if let Some(staged) = staged {
        let runtime = staged.directory.path().join("runtime");
        let record = Complete {
            version: release.version().to_owned(),
            target: release.target().as_str().to_owned(),
            sha256: release.sha256().to_owned(),
        };
        let mut file = File::options()
            .write(true)
            .create_new(true)
            .open(runtime.join(".install-complete.json"))?;
        serde_json::to_writer(&mut file, &record).map_err(io::Error::other)?;
        file.sync_all()?;
        // Windows moves no folder with an open file in it.
        drop(file);
        match move_folder(&runtime, &destination) {
            Ok(()) => {}
            Err(_) if destination.is_dir() => {
                verify_existing(directory, release)?;
            }
            Err(error) => return Err(error.into()),
        }
    }
    let executable = verify_existing(directory, release)?;
    let mut pointer = NamedTempFile::new_in(directory)?;
    serde_json::to_writer(
        pointer.as_file_mut(),
        &Active {
            version: executable.version.clone(),
        },
    )
    .map_err(io::Error::other)?;
    pointer.flush()?;
    pointer.as_file().sync_all()?;
    pointer
        .persist(directory.join("active.json"))
        .map_err(|error| error.error)?;
    Ok(executable)
}

async fn probe(executable: &Executable) -> Result<(), Error> {
    let home = blocking(|| Ok(tempfile::tempdir()?)).await?;
    let mut process = Command::new(&executable.path);
    process.arg("--version").env_clear();
    let output = probe_output(
        process.stdout(Stdio::piped()),
        home.path(),
        Duration::from_secs(20),
    )
    .await?;
    let want = format!("codex-cli {}", executable.version);
    if output.trim() != want {
        return Err(Error::Probe);
    }
    Ok(())
}

async fn probe_output(
    process: &mut Command,
    home: &Path,
    timeout: Duration,
) -> Result<String, Error> {
    process
        .env("HOME", home)
        .env("CODEX_HOME", home)
        .env("USERPROFILE", home)
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    // Only Windows has it, and Node, which npm's Codex starts, ends at once without it.
    if let Some(windows) = std::env::var_os("SystemRoot") {
        process.env("SystemRoot", windows);
    }
    let mut child = tern_server_process::spawn(process)?;
    let stdout = child.stdout.take();
    let mut output = Vec::new();
    let status = tokio::time::timeout(timeout, async {
        if let Some(stdout) = stdout {
            stdout.take(4097).read_to_end(&mut output).await?;
        }
        if output.len() > 4096 {
            return Err(Error::Probe);
        }
        Ok(child.wait().await?)
    })
    .await
    .map_err(|_| Error::Probe)??;
    if !status.success() {
        return Err(Error::Probe);
    }
    String::from_utf8(output).map_err(|_| Error::Probe)
}

#[cfg(test)]
pub(crate) mod tests;
