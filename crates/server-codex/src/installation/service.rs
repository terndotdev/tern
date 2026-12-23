//! A managed download runs independently of the RPC stream that started it.
//! Cancellation and committing contend for the same operation state.
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use serde::Serialize;
use tempfile::NamedTempFile;
use tern_server_paths::move_folder;
use tokio::sync::watch;

use super::{Error, Executable, Installation, Release, Target, blocking};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Phase {
    Idle,
    Downloading,
    Extracting,
    Verifying,
    #[serde(rename = "verifying")]
    Activating,
    Succeeded,
    Failed,
    Cancelled,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallState {
    driver: &'static str,
    pub operation_id: Option<String>,
    pub phase: Phase,
    downloaded_bytes: u64,
    total_bytes: Option<u64>,
    version: String,
    installed_version: Option<String>,
    executable_path: Option<std::path::PathBuf>,
    source: Option<&'static str>,
    can_remove: bool,
    message: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallOffer {
    pub version: String,
    pub total_bytes: Option<u64>,
}

impl From<Release> for InstallOffer {
    fn from(release: Release) -> Self {
        Self {
            total_bytes: release.archive_bytes(),
            version: release.version().to_owned(),
        }
    }
}

struct Control {
    next_operation: u64,
    running: bool,
    removing: bool,
    leases: usize,
    last_lookup: Option<Instant>,
    latest: Option<Release>,
}

pub struct Installer {
    layout: Installation,
    state: watch::Sender<InstallState>,
    control: Mutex<Control>,
    download: Download,
}

/// Keep the managed release available for the lifetime of a child process.
pub struct Lease {
    pub executable: Executable,
    installer: Arc<Installer>,
}

impl Drop for Lease {
    fn drop(&mut self) {
        self.installer.control().leases -= 1;
    }
}

type Download = fn(&Release, &dyn Fn(u64) -> Result<(), Error>) -> Result<NamedTempFile, Error>;

impl Installer {
    pub async fn load(base_dir: &Path, target: Target) -> Arc<Self> {
        Self::load_with(base_dir, target, download).await
    }

    async fn load_with(base_dir: &Path, target: Target, download: Download) -> Arc<Self> {
        let layout = Installation::new(base_dir, target);
        let pinned = Release::pinned(target);
        let mut state = InstallState {
            driver: "codex",
            operation_id: None,
            phase: Phase::Idle,
            downloaded_bytes: 0,
            total_bytes: pinned.archive_bytes(),
            version: pinned.version().to_owned(),
            installed_version: None,
            executable_path: None,
            source: None,
            can_remove: false,
            message: None,
        };
        match layout.active().await {
            Ok(Some(executable)) => {
                state.phase = Phase::Succeeded;
                remember_install(&mut state, executable);
                set_offer(&mut state, &pinned);
            }
            Ok(None) => {}
            Err(error) => {
                state.phase = Phase::Failed;
                state.can_remove = true;
                state.message = Some(error.to_string());
            }
        }
        Arc::new(Self {
            layout,
            state: watch::channel(state).0,
            control: Mutex::new(Control {
                next_operation: 1,
                running: false,
                removing: false,
                leases: 0,
                last_lookup: None,
                latest: None,
            }),
            download,
        })
    }

    pub fn active(&self) -> Option<Executable> {
        let state = self.state.borrow();
        Some(Executable {
            path: state.executable_path.clone()?,
            version: state.installed_version.clone()?,
        })
    }

    pub fn offers(&self) -> Vec<InstallOffer> {
        let control = self.control();
        let pinned = Release::pinned(self.layout.target);
        let offer = self.offer(&control);
        if offer == pinned {
            vec![pinned.into()]
        } else {
            vec![offer.into(), pinned.into()]
        }
    }

    pub fn subscribe(&self) -> watch::Receiver<InstallState> {
        self.state.subscribe()
    }

    fn control(&self) -> MutexGuard<'_, Control> {
        self.control.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A start while the shared installation operation is running observes
    /// that operation. It does not replace it or start a second download.
    pub fn start(self: &Arc<Self>) -> Result<InstallState, Error> {
        self.start_selected(None)
    }

    /// Use the descriptor approved by the provider's current compatibility policy.
    pub fn start_approved(
        self: &Arc<Self>,
        version: &str,
        verified_version: Option<&str>,
    ) -> Result<InstallState, Error> {
        self.start_selected(Some((version, verified_version)))
    }

    fn start_selected(
        self: &Arc<Self>,
        approval: Option<(&str, Option<&str>)>,
    ) -> Result<InstallState, Error> {
        let mut control = self.control();
        if control.removing {
            return Err(Error::Removing);
        }
        if control.running {
            return Ok(self.state.borrow().clone());
        }
        let mut release = self.offer(&control);
        let previous = self.active();
        if let Some((version, _)) = approval
            && release.version() != version
        {
            let pinned = Release::pinned(self.layout.target);
            if pinned.version() != version {
                return Err(Error::OfferChanged);
            }
            release = pinned;
        }
        let reverify = previous.as_ref().is_some_and(|active| {
            approval.is_none_or(|(_, verified)| verified == Some(active.version.as_str()))
                && !newer(release.version(), &active.version)
        });
        let operation = format!("codex-install-{}", control.next_operation);
        control.next_operation += 1;
        control.running = true;
        self.state.send_modify(|state| {
            state.operation_id = Some(operation.clone());
            state.phase = if reverify {
                Phase::Verifying
            } else {
                Phase::Downloading
            };
            if !reverify {
                state.version = release.version().to_owned();
                state.total_bytes = release.archive_bytes();
            }
            state.downloaded_bytes = 0;
            state.message = Some(
                if reverify {
                    "Checking Codex."
                } else {
                    "Downloading Codex."
                }
                .to_owned(),
            );
        });
        let started = self.state.borrow().clone();
        let installer = self.clone();
        tokio::spawn(async move {
            let completed = match previous.filter(|_| reverify) {
                Some(executable) => installer.reverify(executable).await,
                None => installer.install(release).await,
            };
            installer.finish(completed);
        });
        Ok(started)
    }

    /// Once activation begins it publishes either a complete install or an
    /// error. Before that, a cancellation prevents any active-record update.
    pub fn cancel(&self, operation: &str) -> InstallState {
        let control = self.control();
        let state = self.state.borrow().clone();
        if control.running
            && state.operation_id.as_deref() == Some(operation)
            && matches!(
                state.phase,
                Phase::Downloading | Phase::Extracting | Phase::Verifying
            )
        {
            self.state.send_modify(|state| {
                state.phase = Phase::Cancelled;
                state.message = Some("Codex installation was cancelled.".to_owned());
            });
        }
        self.state.borrow().clone()
    }

    pub async fn acquire(self: &Arc<Self>) -> Result<Lease, Error> {
        let _gate = self.layout.gate.lock().await;
        let executable = self.layout.active().await?.ok_or(Error::NotInstalled)?;
        let mut control = self.control();
        if control.removing {
            return Err(Error::Removing);
        }
        control.leases += 1;
        Ok(Lease {
            executable,
            installer: self.clone(),
        })
    }

    pub async fn remove(self: &Arc<Self>, protected: Vec<PathBuf>) -> Result<InstallState, Error> {
        {
            let mut control = self.control();
            if control.removing {
                return Err(Error::Removing);
            }
            if control.running || control.leases != 0 {
                return Err(Error::InUse);
            }
            control.removing = true;
        }

        // Once started, finish removal and publish its result even if the RPC
        // client that requested it disconnects.
        let installer = self.clone();
        tokio::spawn(async move {
            let directory = installer.layout.directory.clone();
            let _gate = installer.layout.gate.lock().await;
            let result = blocking(move || remove_directory(&directory, &protected)).await;
            let mut control = installer.control();
            control.removing = false;
            result?;
            let offer = installer.offer(&control);
            installer.state.send_modify(|state| {
                state.operation_id = None;
                state.phase = Phase::Idle;
                state.downloaded_bytes = 0;
                state.installed_version = None;
                state.executable_path = None;
                state.source = None;
                state.can_remove = false;
                state.message = None;
                set_offer(state, &offer);
            });
            Ok(installer.state.borrow().clone())
        })
        .await
        .map_err(std::io::Error::other)?
    }

    /// The registry supplies the versions it can run. A failed lookup leaves the
    /// pinned release or previous verified offer available.
    pub async fn check_for_update(&self, supported: impl Fn(&str) -> bool + Send + 'static) {
        {
            let mut control = self.control();
            if control
                .last_lookup
                .is_some_and(|last| last.elapsed() < Duration::from_secs(3600))
            {
                return;
            }
            control.last_lookup = Some(Instant::now());
        }
        let target = self.layout.target;
        let lookup = blocking(move || latest(target, supported)).await;
        let Ok(latest) = lookup else { return };
        let mut control = self.control();
        control.latest = latest;
        if !control.running {
            let offer = self.offer(&control);
            self.state.send_modify(|state| set_offer(state, &offer));
        }
    }

    fn offer(&self, control: &Control) -> Release {
        let pinned = Release::pinned(self.layout.target);
        control
            .latest
            .as_ref()
            .filter(|latest| newer(latest.version(), pinned.version()))
            .cloned()
            .unwrap_or(pinned)
    }

    async fn reverify(&self, expected: Executable) -> Result<Executable, Error> {
        let executable = self
            .layout
            .active()
            .await?
            .filter(|active| *active == expected)
            .ok_or(Error::Record)?;
        super::probe(&executable).await?;
        self.phase(Phase::Activating)?;
        Ok(executable)
    }

    async fn install(self: &Arc<Self>, release: Release) -> Result<Executable, Error> {
        if release.target() != self.layout.target {
            return Err(Error::Manifest);
        }
        let installer = self.clone();
        let download = release.clone();
        let file = blocking(move || {
            (installer.download)(&download, &|received| installer.progress(received))
        })
        .await?;
        self.layout
            .install_archive_with(&release, file.path().to_owned(), |phase| self.phase(phase))
            .await
    }

    fn progress(&self, received: u64) -> Result<(), Error> {
        let _control = self.control();
        if self.state.borrow().phase == Phase::Cancelled {
            return Err(Error::Cancelled);
        }
        self.state
            .send_modify(|state| state.downloaded_bytes = received);
        Ok(())
    }

    fn phase(&self, phase: Phase) -> Result<(), Error> {
        let _control = self.control();
        if self.state.borrow().phase == Phase::Cancelled {
            return Err(Error::Cancelled);
        }
        self.state.send_modify(|state| {
            state.phase = phase;
            state.message = Some(
                match phase {
                    Phase::Extracting => "Extracting Codex.",
                    _ => "Checking Codex.",
                }
                .to_owned(),
            );
        });
        Ok(())
    }

    fn finish(&self, completed: Result<Executable, Error>) {
        let mut control = self.control();
        let offer = self.offer(&control);
        self.state.send_modify(|state| {
            if state.phase == Phase::Cancelled {
                set_offer(state, &offer);
                return;
            }
            match completed {
                Ok(executable) => {
                    state.phase = Phase::Succeeded;
                    state.message = None;
                    remember_install(state, executable);
                }
                Err(error) => {
                    state.phase = Phase::Failed;
                    state.message = Some(error.to_string());
                }
            }
            set_offer(state, &offer);
        });
        control.running = false;
    }
}

fn remove_directory(directory: &Path, protected: &[PathBuf]) -> Result<(), Error> {
    use std::fs;
    use std::io;

    match directory.symlink_metadata() {
        Ok(metadata) if !metadata.is_dir() => return Err(Error::Record),
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    }
    let _exclusive = super::shadow::maintenance(directory)?;
    let managed = fs::canonicalize(directory)?;
    for path in protected {
        let absolute = std::path::absolute(path)?;
        let candidate = fs::canonicalize(&absolute).unwrap_or(absolute);
        if candidate.starts_with(&managed) || candidate.starts_with(directory) {
            return Err(Error::ProtectedPath);
        }
    }

    // Move the directory aside atomically before deleting it. A failure to
    // rename leaves the installed release available.
    let outside = directory.parent().ok_or(Error::Record)?;
    let removed = tempfile::tempdir_in(outside)?;
    move_folder(directory, &removed.path().join("codex"))?;
    Ok(())
}

fn remember_install(state: &mut InstallState, executable: Executable) {
    state.installed_version = Some(executable.version);
    state.executable_path = Some(executable.path);
    state.source = Some("managed");
    state.can_remove = true;
}

fn set_offer(state: &mut InstallState, offer: &Release) {
    if let Some(installed) = &state.installed_version
        && newer(installed, offer.version())
    {
        state.version.clone_from(installed);
        state.total_bytes = None;
    } else {
        state.version = offer.version().to_owned();
        state.total_bytes = offer.archive_bytes();
    }
}

fn download(
    release: &Release,
    progress: &dyn Fn(u64) -> Result<(), Error>,
) -> Result<NamedTempFile, Error> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .https_only(true)
        .max_redirects(5)
        .timeout_global(Some(Duration::from_secs(45 * 60)))
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_recv_response(Some(Duration::from_secs(30)))
        .timeout_per_read(Some(Duration::from_secs(15)))
        .build()
        .into();
    progress(0)?;
    let response = agent
        .get(release.url())
        .call()
        .map_err(|_| Error::Download)?;
    let mut reader = response.into_body().into_reader();
    let mut file = NamedTempFile::new()?;
    let cap = super::archive::archive_limit(release);
    let mut bytes = 0;
    let mut progress_at = Instant::now();
    let mut buffer = vec![0; 128 * 1024];
    loop {
        let count = reader.read(&mut buffer).map_err(|_| Error::Download)?;
        if count == 0 {
            break;
        }
        bytes += count as u64;
        if bytes > cap {
            return Err(Error::Integrity);
        }
        if progress_at.elapsed() >= Duration::from_millis(250) {
            progress(bytes)?;
            progress_at = Instant::now();
        }
        file.write_all(&buffer[..count])?;
    }
    progress(bytes)?;
    file.flush()?;
    Ok(file)
}

fn newer(left: &str, right: &str) -> bool {
    match (semver::Version::parse(left), semver::Version::parse(right)) {
        (Ok(left), Ok(right)) => left > right,
        _ => false,
    }
}

fn latest(target: Target, supported: impl FnOnce(&str) -> bool) -> Result<Option<Release>, Error> {
    use serde::Deserialize;
    #[derive(Deserialize)]
    struct Latest {
        version: String,
    }

    let agent: ureq::Agent = ureq::Agent::config_builder()
        .https_only(true)
        .max_redirects(5)
        .timeout_global(Some(Duration::from_secs(20)))
        .build()
        .into();
    let get = |url: &str| -> Result<String, Error> {
        let response = agent.get(url).call().map_err(|_| Error::Download)?;
        let mut text = String::new();
        response
            .into_body()
            .into_reader()
            .take(131_073)
            .read_to_string(&mut text)
            .map_err(|_| Error::Download)?;
        if text.len() > 131_072 {
            return Err(Error::Download);
        }
        Ok(text)
    };
    let latest = get("https://registry.npmjs.org/@openai/codex/latest")?;
    let Latest { version } = serde_json::from_str(&latest).map_err(|_| Error::Download)?;
    if !super::release::valid_version(&version) || !supported(&version) {
        return Ok(None);
    }
    let base = format!("https://github.com/openai/codex/releases/download/rust-v{version}");
    let checksums = get(&format!("{base}/codex-package_SHA256SUMS"))?;
    let filename = format!("codex-package-{}.tar.gz", target.as_str());
    Ok(checksum(&checksums, &filename)
        .and_then(|digest| Release::new(target, version, digest, None)))
}

fn checksum(checksums: &str, filename: &str) -> Option<String> {
    let mut found = checksums.lines().filter_map(|line| {
        let (digest, path) = line.trim().split_once(char::is_whitespace)?;
        let path = path.trim_start();
        let digest = digest.to_ascii_lowercase();
        (path.strip_prefix('*').unwrap_or(path) == filename
            && super::release::valid_digest(&digest))
        .then_some(digest)
    });
    let digest = found.next()?;
    // Refuse contradictory declarations for the same release asset.
    found.all(|other| other == digest).then_some(digest)
}

#[cfg(test)]
mod tests;
