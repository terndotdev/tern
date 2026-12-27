//! Installing Google's native agy for managed instances (`AntigravityInstallation.ts`'s
//! `start`, `install`, `cancel`, `remove` and startup), as the registry's [`Installer`].
//!
//! An install downloads the release this platform's manifest names, checks its SHA-512, takes
//! the one executable out of the archive, checks that it starts as the expected release, then
//! publishes it under `versions/<id>` and points `active.json` at it, all under the cross-process
//! lock. A damaged release in the way is moved aside and put back if publishing fails.

pub(crate) mod files;
pub(crate) mod release;

use std::cmp::Ordering;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use futures_util::future::BoxFuture;
use futures_util::stream::{BoxStream, StreamExt};
use serde_json::{Value, json};
use tern_server_paths::{move_folder, programs};
use tern_server_provider::semver;
use tokio::sync::watch;

use super::installation::{
    InstallError, Installation, RELEASE_RECORD, Source, is_release_id, lock, platform,
};
use super::{DRIVER, lock as lock_mutex};
use crate::driver::Host;
use crate::install::{InstallError as RegistryInstallError, Installer};
use files::{is_symlink, remove_tree};
use release::{Asset, Platform, Releases};
use tern_server_acp_antigravity::profile::{
    AuthConfig, BrowserHelper, ProfileInput, prepare_profile,
};
use tern_server_acp_antigravity::setup::{NoClient, SetupLaunch, setup_runtime_options};
use tern_server_acp_core::rpc::AcpError;
use tern_server_acp_core::runtime::AcpRuntime;

const UPDATE_CHECK_INTERVAL: Duration = Duration::from_secs(60 * 60);
const VALIDATION_TIMEOUT: Duration = Duration::from_secs(90);
const FREE_SPACE_MARGIN: u64 = 256 * 1024 * 1024;

/// Checks that an executable starts as release `version`.
pub(crate) type Validate =
    Arc<dyn Fn(PathBuf, String) -> BoxFuture<'static, Result<(), InstallError>> + Send + Sync>;

/// The managed runtime's installer, one per server.
pub(crate) struct ManagedInstaller {
    installation: Arc<Installation>,
    host: Arc<Host>,
    releases: Releases,
    validate: Validate,
    platform: Platform,
    state: watch::Sender<Value>,
    inner: Mutex<Inner>,
    me: Weak<ManagedInstaller>,
}

#[derive(Default)]
struct Inner {
    /// The release the last check offered, unless withdrawn.
    release: Option<Asset>,
    checked_at: Option<Instant>,
    /// The running operation's id and work.
    running: Option<(String, tokio::task::AbortHandle)>,
}

fn running(state: &Value) -> bool {
    matches!(
        state["phase"].as_str(),
        Some("downloading" | "extracting" | "verifying")
    )
}

/// A failure with no words of its own; [`ManagedInstaller::install`] words it.
fn unworded<E>(_: E) -> InstallError {
    InstallError::new("", "")
}

/// Whether a folder moved. It may wait for what is open in the folder, so not on this thread.
async fn moved(from: &Path, to: &Path) -> bool {
    let (from, to) = (from.to_owned(), to.to_owned());
    tokio::task::spawn_blocking(move || move_folder(&from, &to))
        .await
        .is_ok_and(|moved| moved.is_ok())
}

fn registry_error(error: InstallError) -> RegistryInstallError {
    RegistryInstallError {
        operation: error.operation,
        detail: error.detail,
    }
}

impl ManagedInstaller {
    pub(crate) fn new(
        installation: Arc<Installation>,
        host: Arc<Host>,
        releases: Releases,
        validate: Validate,
    ) -> Arc<Self> {
        let (os, arch) = platform();
        let musl = os == "linux"
            && Path::new(if arch == "arm64" {
                "/lib/libc.musl-aarch64.so.1"
            } else {
                "/lib/libc.musl-x86_64.so.1"
            })
            .exists();
        let installer = Arc::new_cyclic(|me| Self {
            installation,
            host,
            releases,
            validate,
            platform: Platform { os, arch, musl },
            state: watch::channel(json!({
                "driver": DRIVER, "operationId": null, "phase": "idle", "downloadedBytes": 0,
                "totalBytes": null, "version": null, "installedVersion": null,
                "canRemove": false, "message": null,
            }))
            .0,
            inner: Mutex::default(),
            me: me.clone(),
        });
        let startup = Arc::downgrade(&installer);
        tokio::spawn(async move {
            if let Some(installer) = startup.upgrade() {
                installer.startup().await;
            }
        });
        installer
    }

    fn update(&self, change: impl FnOnce(&mut Value)) {
        self.state.send_modify(change);
    }

    fn report(&self, phase: &str, message: &str) {
        self.update(|state| {
            state["phase"] = json!(phase);
            state["message"] = json!(message);
        });
    }

    fn environment(&self) -> HashMap<String, String> {
        (self.host.environment)()
    }

    fn ensure_eligible(&self, version: &str) -> Result<(), InstallError> {
        if self.installation.withdrawn(version) {
            return Err(InstallError::new(
                "verify",
                "This Antigravity release was withdrawn. Check for updates and try again.",
            ));
        }
        Ok(())
    }

    fn ensure_real_root(&self, operation: &str) -> Result<(), InstallError> {
        if self.installation.symlinked_root() {
            return Err(InstallError::new(
                operation,
                "The managed Antigravity directory is a symbolic link. Remove it and reinstall.",
            ));
        }
        Ok(())
    }

    async fn validate(&self, executable: &Path, version: &str) -> Result<(), InstallError> {
        let check = (self.validate)(executable.to_path_buf(), version.to_owned());
        match tokio::time::timeout(VALIDATION_TIMEOUT, check).await {
            Ok(result) => result,
            Err(_) => Err(InstallError::new(
                "verify",
                "Antigravity runtime verification timed out after 90 seconds. Check this environment's server logs for startup errors, then retry installation.",
            )),
        }
    }

    /// `refreshRelease`: the latest release for this platform; a periodic check runs at most
    /// hourly and only while update checks are on.
    async fn refresh_release(&self, explicit: bool) {
        let Some(target) = self.platform.target() else {
            return;
        };
        if !explicit && self.host.settings()["enableProviderUpdateChecks"] == false {
            return;
        }
        {
            let mut inner = lock_mutex(&self.inner);
            let recent = inner
                .checked_at
                .is_some_and(|at| at.elapsed() < UPDATE_CHECK_INTERVAL);
            if !explicit && recent {
                return;
            }
            inner.checked_at = Some(Instant::now());
        }
        let latest = release::fetch_manifest(&self.releases, &target)
            .await
            .and_then(|value| {
                release::parse_release(&value, self.platform, &self.releases.download_base)
            });
        let Some(latest) = latest else {
            return;
        };
        if self.installation.withdrawn(&latest.version) {
            lock_mutex(&self.inner).release = None;
            return;
        }
        lock_mutex(&self.inner).release = Some(latest.clone());
        let installation = self.installation.clone();
        self.update(|state| {
            if running(state) {
                return;
            }
            let installed = state["installedVersion"].as_str().map(str::to_owned);
            let keep = installed.as_deref().is_some_and(|installed| {
                semver::compare(installed, &latest.version) == Ordering::Greater
                    && !installation.withdrawn(installed)
            });
            state["version"] = json!(if keep {
                installed.unwrap_or_default()
            } else {
                latest.version.clone()
            });
            state["totalBytes"] = Value::Null;
        });
    }

    /// `start`.
    async fn start_install(&self) -> Result<Value, InstallError> {
        let current = self.state.borrow().clone();
        if running(&current) {
            return Ok(current);
        }
        self.refresh_release(true).await;
        let _gate = self.installation.gate.lock().await;
        let current = self.state.borrow().clone();
        if running(&current) {
            return Ok(current);
        }
        if !self.installation.supported {
            let (os, arch) = platform();
            return Err(InstallError::new(
                "start",
                &format!(
                    "Google does not publish an Antigravity runtime for {os}-{arch}. Use a supported remote environment or a custom executable."
                ),
            ));
        }
        let asset = lock_mutex(&self.inner)
            .release
            .clone()
            .filter(|asset| !self.installation.withdrawn(&asset.version));
        let installed = self
            .installation
            .resolve_unlocked("", &self.environment())
            .ok();
        let reuse = installed.filter(|installed| {
            installed.source == Source::Managed
                && asset.as_ref().is_none_or(|asset| {
                    semver::compare(
                        installed.version.as_deref().unwrap_or_default(),
                        &asset.version,
                    ) == Ordering::Greater
                })
        });
        if asset.is_none() && reuse.is_none() {
            return Err(InstallError::new(
                "start",
                "Could not find a native Antigravity CLI release. Check the network connection and try again.",
            ));
        }
        let operation = uuid::Uuid::new_v4().to_string();
        let version = reuse
            .as_ref()
            .and_then(|reuse| reuse.version.clone())
            .or_else(|| asset.as_ref().map(|asset| asset.version.clone()));
        let next = json!({
            "driver": DRIVER, "operationId": operation,
            "phase": if reuse.is_none() { "downloading" } else { "verifying" },
            "downloadedBytes": 0, "totalBytes": null, "version": version,
            "installedVersion": current["installedVersion"], "canRemove": current["canRemove"],
            "message": if reuse.is_none() {
                "Downloading Google's official Antigravity runtime."
            } else {
                "Checking the installed runtime."
            },
        });
        self.state.send_replace(next.clone());
        let me = self.me.clone();
        let work = tokio::spawn(async move {
            let Some(installer) = me.upgrade() else {
                return Ok(());
            };
            match (reuse, asset) {
                (Some(reuse), _) => {
                    let version = reuse.version.clone().unwrap_or_default();
                    installer.validate(&reuse.path, &version).await?;
                    installer.ensure_eligible(&version)?;
                    installer.update(|state| {
                        state["phase"] = json!("succeeded");
                        state["installedVersion"] = json!(version);
                        state["message"] = Value::Null;
                    });
                    Ok(())
                }
                (None, Some(asset)) => installer.install(&asset).await,
                (None, None) => Ok(()),
            }
        });
        lock_mutex(&self.inner).running = Some((operation.clone(), work.abort_handle()));
        let me = self.me.clone();
        tokio::spawn(async move {
            let result = work.await;
            let Some(installer) = me.upgrade() else {
                return;
            };
            let ended = match result {
                Ok(Ok(())) => None,
                Ok(Err(error)) => Some(("failed", error.detail)),
                Err(join) if join.is_cancelled() => Some((
                    "cancelled",
                    "Installation cancelled. The previous runtime is unchanged.".to_owned(),
                )),
                Err(_) => Some((
                    "failed",
                    "Could not finish the Antigravity installation. Check disk space and directory access."
                        .to_owned(),
                )),
            };
            if let Some((phase, message)) = ended {
                installer.update(|state| {
                    if state["operationId"] == operation.as_str() && state["phase"] != "succeeded" {
                        state["phase"] = json!(phase);
                        state["message"] = json!(message);
                    }
                });
            }
            let mut inner = lock_mutex(&installer.inner);
            if inner
                .running
                .as_ref()
                .is_some_and(|(id, _)| *id == operation)
            {
                inner.running = None;
            }
        });
        Ok(next)
    }

    /// `install`: the release downloaded, checked and published, or the error that stopped it.
    async fn install(&self, asset: &Asset) -> Result<(), InstallError> {
        let installed = self.install_steps(asset, files::free_bytes).await;
        installed.map_err(|error| {
            if error.operation.is_empty() {
                InstallError::new(
                    "install",
                    "Could not install Antigravity. Check free disk space and directory access, then try again.",
                )
            } else {
                error
            }
        })
    }

    async fn install_steps(
        &self,
        asset: &Asset,
        free_bytes: impl FnOnce(&Path) -> Option<u64> + Send + 'static,
    ) -> Result<(), InstallError> {
        self.ensure_eligible(&asset.version)?;
        let installation = &self.installation;
        let versions = installation.versions();
        self.ensure_real_root("install")?;
        std::fs::create_dir_all(&versions).map_err(unworded)?;
        self.ensure_real_root("install")?;
        self.update(|state| state["canRemove"] = json!(true));
        let id = asset.release_id().to_owned();
        let destination = versions.join(&id);
        if (destination.exists() || is_symlink(&destination))
            && let Ok(existing) = installation.inspect(&id)
        {
            if existing.version.as_deref() != Some(asset.version.as_str()) {
                return Err(InstallError::new(
                    "verify",
                    "The existing managed release has the wrong version. Remove it before reinstalling.",
                ));
            }
            self.report("verifying", "Checking the installed runtime.");
            self.validate(&existing.path, &asset.version).await?;
            return self.activate(asset).await;
        }
        let required = files::MAX_DOWNLOAD_BYTES + files::MAX_EXECUTABLE_BYTES + FREE_SPACE_MARGIN;
        // Asking a remote volume for its quota can block.
        let parent = versions.clone();
        let free = tokio::task::spawn_blocking(move || free_bytes(&parent))
            .await
            .map_err(unworded)?;
        if free.is_some_and(|free| free < required) {
            return Err(InstallError::new(
                "download",
                &format!(
                    "Antigravity needs at least {} MiB of free space to install.",
                    required.div_ceil(1024 * 1024)
                ),
            ));
        }
        let staging = Staging::new(installation.managed.clone(), &versions).map_err(unworded)?;
        let archive = staging.path().join("download");
        let pair = staging.path().join("runtime");
        std::fs::create_dir(&pair).map_err(unworded)?;
        let progress = {
            let state = self.state.clone();
            move |bytes: u64| state.send_modify(|state| state["downloadedBytes"] = json!(bytes))
        };
        let (releases, owned, path) = (self.releases.clone(), asset.clone(), archive.clone());
        tokio::task::spawn_blocking(move || files::download(&releases, &owned, &path, &progress))
            .await
            .map_err(unworded)??;
        self.report("extracting", "Extracting the verified runtime.");
        let (owned, from, to) = (asset.clone(), archive.clone(), pair.clone());
        let executable = tokio::task::spawn_blocking(move || files::extract(&owned, &from, &to))
            .await
            .map_err(unworded)??;
        self.report("verifying", "Checking the downloaded runtime.");
        self.validate(&executable, &asset.version).await?;
        let bytes = std::fs::metadata(&executable).map_err(unworded)?.len();
        let record = json!({
            "releaseId": id, "version": asset.version,
            "executable": { "name": asset.executable_name, "bytes": bytes },
        });
        let record_path = pair.join(RELEASE_RECORD);
        files::write_new(&record_path, record.to_string().as_bytes(), 0o600).map_err(unworded)?;
        // The folder itself is locked after it moves: macOS needs it writable to rename it.
        files::chmod(&executable, 0o555).map_err(unworded)?;
        files::chmod(&record_path, 0o400).map_err(unworded)?;
        let published = self.publish(asset, &staging, &pair).await?;
        if let Some(existing) = published {
            self.validate(&existing, &asset.version).await?;
            self.activate(asset).await?;
        }
        Ok(())
    }

    /// Moves the checked release into place and activates it, under the gate and the lock. Answers
    /// the executable of a valid release another install published first, to check and activate.
    async fn publish(
        &self,
        asset: &Asset,
        staging: &Staging,
        pair: &Path,
    ) -> Result<Option<PathBuf>, InstallError> {
        let installation = &self.installation;
        let id = asset.release_id();
        let destination = installation.versions().join(id);
        let pointer = self.pointer_directory()?;
        let _gate = installation.gate.lock().await;
        let _locked = lock::lock(&installation.managed, "activate").await?;
        let failed = |detail: &str| InstallError::new("activate", detail);
        self.ensure_real_root("activate")?;
        if !destination.exists() && !is_symlink(&destination) {
            if moved(pair, &destination).await {
                if let Err(error) = self.write_and_activate(asset, pointer.path()) {
                    let _ = remove_tree(&installation.managed, &destination);
                    return Err(error);
                }
                return Ok(None);
            }
            if !destination.exists() && !is_symlink(&destination) {
                return Err(failed(
                    "Could not publish the Antigravity runtime. The previous release is unchanged. Try again.",
                ));
            }
        }
        if let Ok(existing) = installation.inspect(id) {
            if existing.version.as_deref() != Some(asset.version.as_str()) {
                return Err(failed(
                    "Another installation published a different Antigravity release.",
                ));
            }
            return Ok(Some(existing.path));
        }
        // A session already running may hold a release `acquire` would no longer lease.
        if installation.leased(Some(&destination)) {
            return Err(failed(
                "Stop Antigravity sessions and sign-in flows before reinstalling its managed runtime.",
            ));
        }
        let displaced = staging.path().join("displaced");
        files::unlock_tree(&installation.managed, &destination);
        if !moved(&destination, &displaced).await {
            return Err(failed(
                "Could not replace the damaged Antigravity runtime. Check for open processes and try again.",
            ));
        }
        if !moved(pair, &destination).await {
            let restored = moved(&displaced, &destination).await;
            return Err(failed(if restored {
                "Could not replace the damaged Antigravity runtime. The previous files were restored. Try again."
            } else {
                "Could not replace the damaged Antigravity runtime, and the damaged files could not be restored. Reinstall Antigravity."
            }));
        }
        if self.write_and_activate(asset, pointer.path()).is_err() {
            let rolled_back = remove_tree(&installation.managed, &destination).is_ok()
                && moved(&displaced, &destination).await;
            return Err(failed(if rolled_back {
                "Could not activate the repaired Antigravity runtime. The previous files were restored. Try again."
            } else {
                "Could not activate the repaired Antigravity runtime, and the damaged files could not be restored. Reinstall Antigravity."
            }));
        }
        Ok(None)
    }

    /// A new `active.json.*` folder beside the pointer, for its replacement.
    fn pointer_directory(&self) -> Result<tempfile::TempDir, InstallError> {
        tempfile::Builder::new()
            .prefix("active.json.")
            .tempdir_in(&self.installation.managed)
            .map_err(|_| InstallError::new("", ""))
    }

    /// `activate`, for a release already in place.
    async fn activate(&self, asset: &Asset) -> Result<(), InstallError> {
        let failed = || {
            InstallError::new(
                "activate",
                "Could not activate Antigravity. The previous runtime is unchanged. Check for locked files and try again.",
            )
        };
        let pointer = self.pointer_directory().map_err(|_| failed())?;
        let _gate = self.installation.gate.lock().await;
        let _locked = lock::lock(&self.installation.managed, "activate").await?;
        self.write_and_activate(asset, pointer.path())
    }

    /// `writeAndActivate`: the release checked again, made read-only and named in `active.json`;
    /// the others go.
    fn write_and_activate(&self, asset: &Asset, pointer: &Path) -> Result<(), InstallError> {
        let installation = &self.installation;
        let failed = || {
            InstallError::new(
                "activate",
                "Could not activate Antigravity. The previous runtime is unchanged. Check for locked files and try again.",
            )
        };
        self.ensure_real_root("activate")?;
        self.ensure_eligible(&asset.version)?;
        let id = asset.release_id();
        let inspected = installation.inspect(id).map_err(|_| failed())?;
        if inspected.version.as_deref() != Some(asset.version.as_str()) {
            return Err(failed());
        }
        let directory = installation.versions().join(id);
        files::lock_release(
            &installation.versions(),
            &directory,
            &inspected.path,
            &directory.join(RELEASE_RECORD),
            true,
        )?;
        let contents = pointer.join("contents.tmp");
        let active = json!({ "releaseId": id }).to_string();
        files::write_new(&contents, active.as_bytes(), 0o600).map_err(|_| failed())?;
        std::fs::rename(&contents, installation.active_path()).map_err(|_| failed())?;
        self.prune();
        let version = asset.version.clone();
        self.update(|state| {
            state["phase"] = json!("succeeded");
            state["installedVersion"] = json!(version);
            state["message"] = Value::Null;
        });
        Ok(())
    }

    /// `pruneInactiveReleasesBody`: every release but the active one, unless leased. Best
    /// effort; the next start finishes it.
    fn prune(&self) {
        let installation = &self.installation;
        if installation.symlinked_root() {
            return;
        }
        let Ok(Some(active)) = installation.active_release() else {
            return;
        };
        let versions = installation.versions();
        for entry in std::fs::read_dir(&versions).into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let directory = versions.join(&name);
            if name == active || !is_release_id(&name) || installation.leased(Some(&directory)) {
                continue;
            }
            let _ = remove_tree(&installation.managed, &directory);
        }
    }

    /// `remove`: the managed runtime deleted, unless a session or an install uses it or an
    /// instance names a path inside it.
    async fn remove_installation(&self, protected: Vec<PathBuf>) -> Result<(), InstallError> {
        let installation = &self.installation;
        let _gate = installation.gate.lock().await;
        if running(&self.state.borrow()) || installation.leased(None) {
            return Err(InstallError::new(
                "remove",
                "Stop Antigravity sessions and sign-in flows before removing its managed runtime.",
            ));
        }
        let managed = &installation.managed;
        if managed.exists() || is_symlink(managed) {
            let _locked = lock::lock(managed, "remove").await?;
            if !is_symlink(managed)
                && let Ok(real) = tern_server_paths::canonicalize(managed)
            {
                let environment = self.environment();
                for path in &protected {
                    let text = path.display().to_string();
                    let inside_release = installation
                        .resolve_unlocked(text.trim(), &environment)
                        .is_ok_and(|selected| selected.release_directory.is_some());
                    let candidate = tern_server_paths::canonicalize(path)
                        .unwrap_or_else(|_| std::path::absolute(path).unwrap_or(path.clone()));
                    if inside_release || (candidate.starts_with(&real) && candidate != real) {
                        return Err(InstallError::new(
                            "remove",
                            "A provider instance has a custom path inside this managed runtime. Clear that path before removing it.",
                        ));
                    }
                }
                if !is_symlink(&installation.versions()) {
                    files::unlock_tree(managed, &installation.versions());
                }
            }
            let removed = if is_symlink(managed) {
                std::fs::remove_file(managed)
            } else {
                std::fs::remove_dir_all(managed)
            };
            removed.map_err(|_| {
                InstallError::new(
                    "remove",
                    "Could not remove the managed Antigravity runtime. Check for open processes and try again.",
                )
            })?;
        }
        self.update(|state| {
            state["operationId"] = Value::Null;
            state["phase"] = json!("idle");
            state["downloadedBytes"] = json!(0);
            state["installedVersion"] = Value::Null;
            state["canRemove"] = json!(false);
            state["message"] = Value::Null;
        });
        Ok(())
    }

    /// What startup finds: whether there is anything to remove, and the active release, locked
    /// read-only again.
    async fn startup(&self) {
        let installation = &self.installation;
        let managed = &installation.managed;
        let exists = managed.exists() || is_symlink(managed);
        self.update(|state| state["canRemove"] = json!(exists));
        if !installation.active_path().exists() {
            return;
        }
        let found = async {
            let _gate = installation.gate.lock().await;
            let _locked = lock::lock(managed, "activate").await?;
            if !installation.active_path().exists() {
                let exists = managed.exists() || is_symlink(managed);
                self.update(|state| state["canRemove"] = json!(exists));
                return Ok(None);
            }
            self.ensure_real_root("activate")?;
            let active = installation.active_release()?.unwrap_or_default();
            let installed = installation.inspect(&active)?;
            if let Some(directory) = &installed.release_directory {
                let _ = files::lock_release(
                    &installation.versions(),
                    directory,
                    &installed.path,
                    &directory.join(RELEASE_RECORD),
                    false,
                );
            }
            Ok::<_, InstallError>(installed.version)
        }
        .await;
        match found {
            Ok(Some(version)) => self.update(|state| state["installedVersion"] = json!(version)),
            Ok(None) => {}
            Err(error) if error.detail.starts_with("Another Antigravity installation") => {}
            Err(error) => self.update(|state| {
                state["phase"] = json!("failed");
                state["message"] = json!(if error.detail.is_empty() {
                    "The managed Antigravity runtime is incomplete. Remove it and reinstall."
                        .to_owned()
                } else {
                    error.detail
                });
            }),
        }
        if !running(&self.state.borrow())
            && let Ok(_gate) = installation.gate.try_lock()
            && let Ok(_locked) = lock::lock(managed, "activate").await
        {
            self.prune();
        }
    }
}

/// `versions/.install-*`, made writable and removed once the install ends.
struct Staging {
    managed: PathBuf,
    directory: tempfile::TempDir,
}

impl Staging {
    fn new(managed: PathBuf, versions: &Path) -> std::io::Result<Self> {
        let directory = tempfile::Builder::new()
            .prefix(".install-")
            .tempdir_in(versions)?;
        Ok(Self { managed, directory })
    }

    fn path(&self) -> &Path {
        self.directory.path()
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        files::unlock_tree(&self.managed, self.path());
    }
}

impl Installer for ManagedInstaller {
    fn admit(&self, config: &Value) -> Result<(), String> {
        if config["setupMode"] == "existing" {
            return Err("This instance uses the existing agy CLI. Switch to the managed runtime to manage installation in tern.".into());
        }
        Ok(())
    }

    fn state(&self) -> Value {
        self.state.borrow().clone()
    }

    fn changes(&self) -> BoxStream<'static, Value> {
        let changes = self.state.subscribe();
        futures_util::stream::unfold((changes, true), |(mut changes, first)| async move {
            if !first && changes.changed().await.is_err() {
                return None;
            }
            let state = changes.borrow_and_update().clone();
            Some((state, (changes, false)))
        })
        .boxed()
    }

    fn start(&self) -> BoxFuture<'static, Result<Value, RegistryInstallError>> {
        let me = self.me.upgrade();
        Box::pin(async move {
            let Some(me) = me else {
                return Err(registry_error(InstallError::new(
                    "start",
                    "Could not start the Antigravity installation.",
                )));
            };
            me.start_install().await.map_err(registry_error)
        })
    }

    fn cancel(
        &self,
        operation_id: String,
    ) -> BoxFuture<'static, Result<Value, RegistryInstallError>> {
        let me = self.me.upgrade();
        Box::pin(async move {
            let Some(me) = me else {
                return Err(registry_error(InstallError::new(
                    "cancel",
                    "This installation is no longer current. Refresh its status before cancelling.",
                )));
            };
            let _gate = me.installation.gate.lock().await;
            let current = me.state();
            if current["operationId"] != operation_id.as_str() {
                return Err(registry_error(InstallError::new(
                    "cancel",
                    "This installation is no longer current. Refresh its status before cancelling.",
                )));
            }
            let work = lock_mutex(&me.inner)
                .running
                .as_ref()
                .filter(|(id, _)| *id == operation_id)
                .map(|(_, work)| work.clone());
            if let Some(work) = work.filter(|_| running(&current)) {
                work.abort();
                me.update(|state| {
                    if state["operationId"] == operation_id.as_str() && running(state) {
                        state["phase"] = json!("cancelled");
                        state["message"] =
                            json!("Installation cancelled. The previous runtime is unchanged.");
                    }
                });
            }
            Ok(me.state())
        })
    }

    fn remove(
        &self,
        protected: Vec<PathBuf>,
    ) -> BoxFuture<'static, Result<(), RegistryInstallError>> {
        let me = self.me.upgrade();
        Box::pin(async move {
            let Some(me) = me else {
                return Ok(());
            };
            me.remove_installation(protected)
                .await
                .map_err(registry_error)
        })
    }

    fn check_for_update(&self) -> BoxFuture<'static, ()> {
        let me = self.me.upgrade();
        Box::pin(async move {
            if let Some(me) = me {
                me.refresh_release(false).await;
            }
        })
    }

    fn refreshes_models_after_install(&self) -> bool {
        true
    }
}

/// `validate`: the executable starts in a throwaway profile and identifies as Google's release
/// `version` with what tern needs of it.
pub(crate) fn acp_validator(
    host: Arc<Host>,
    helper: BrowserHelper,
    client_version: String,
) -> Validate {
    Arc::new(move |executable: PathBuf, version: String| {
        let (environment, helper, client_version) =
            ((host.environment)(), helper.clone(), client_version.clone());
        Box::pin(async move {
            validate_with_acp(
                &executable,
                &version,
                &environment,
                &helper,
                &client_version,
            )
            .await
        })
    })
}

async fn validate_with_acp(
    executable: &Path,
    version: &str,
    environment: &HashMap<String, String>,
    helper: &BrowserHelper,
    client_version: &str,
) -> Result<(), InstallError> {
    let could_not_start = || {
        InstallError::new(
            "verify",
            "The downloaded Antigravity runtime could not start in this environment.",
        )
    };
    let profile_directory = tempfile::Builder::new()
        .prefix("tern-antigravity-validate-")
        .tempdir()
        .map_err(|_| could_not_start())?;
    let auth = AuthConfig {
        method: "oauth-personal".into(),
        api_key: String::new(),
        gcp_project: String::new(),
        gcp_location: String::new(),
    };
    let home = programs::home(environment)
        .map_or_else(|| profile_directory.path().to_path_buf(), PathBuf::from);
    let profile = prepare_profile(ProfileInput {
        profile_directory: profile_directory.path(),
        base_env: environment,
        auth: &auth,
        user_home: &home,
        temp_directory: Some(profile_directory.path()),
        helper,
    })
    .await
    .map_err(|error| validation_failure(&error))?;
    let options = setup_runtime_options(
        SetupLaunch {
            command: executable.display().to_string(),
            args: profile.spawn_args(),
            env: profile.environment(environment, &auth, None),
            cwd: profile_directory.path().to_path_buf(),
            auth_method: Some(auth.method.clone()),
            client_version: client_version.to_owned(),
        },
        None,
    );
    let (runtime, _events) = AcpRuntime::spawn(options, Arc::new(NoClient))
        .map_err(|error| validation_failure(&error))?;
    let initialized = runtime.initialize().await;
    runtime.close().await;
    let initialized = initialized.map_err(|error| validation_failure(&error))?;
    let capabilities = &initialized["agentCapabilities"];
    let identified = initialized["agentInfo"]["name"] == "Antigravity ACP Server"
        && initialized["agentInfo"]["version"] == version
        && matches!(initialized["protocolVersion"].as_i64(), Some(1 | 2))
        && capabilities["loadSession"] == true
        && truthy(&capabilities["sessionCapabilities"]["resume"])
        && truthy(&capabilities["auth"]["logout"])
        && initialized["authMethods"]
            .as_array()
            .is_some_and(|methods| {
                methods
                    .iter()
                    .any(|method| method["id"] == "oauth-personal")
            });
    if !identified {
        return Err(InstallError::new(
            "verify",
            "The downloaded runtime did not identify as the expected Google Antigravity release.",
        ));
    }
    Ok(())
}

fn truthy(value: &Value) -> bool {
    !matches!(value, Value::Null | Value::Bool(false))
        && value.as_f64() != Some(0.0)
        && value.as_str() != Some("")
}

/// Why the runtime did not start, as far as its stderr tells.
fn validation_failure(error: &AcpError) -> InstallError {
    let stderr = match error {
        AcpError::ProcessExited { stderr, .. } => stderr.as_deref().unwrap_or_default(),
        _ => "",
    };
    #[expect(
        clippy::expect_used,
        reason = "the fixed pattern has two literal alternatives in a balanced group between two supported word boundaries"
    )]
    static IPV6: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"\b(?:AF_INET6|enforce_kernel_ipv6_support)\b")
            .expect("the pattern compiles")
    });
    let detail = if IPV6.is_match(stderr) {
        "Antigravity requires IPv6 socket support. Enable IPv6 in this environment. On WSL, remove ipv6.disable=1 from .wslconfig and run wsl --shutdown."
    } else if stderr.contains("page-size.cc")
        || stderr.contains("Compile-time page size does not match")
    {
        "Google's linux-arm64 Antigravity runtime needs a kernel with 4 KiB memory pages, and this kernel uses larger pages (as on Asahi Linux or Raspberry Pi 5). Use a remote environment or a custom Antigravity executable."
    } else {
        "The downloaded Antigravity runtime could not start in this environment."
    };
    InstallError::new("verify", detail)
}

#[cfg(test)]
#[test]
fn fixed_regex_classifies_only_standalone_ipv6_diagnostics() {
    let detail = |stderr: &str| {
        validation_failure(&AcpError::ProcessExited {
            code: Some(1),
            signal: None,
            stderr: Some(stderr.to_owned()),
        })
        .detail
    };
    for stderr in ["socket(AF_INET6): failed", "(enforce_kernel_ipv6_support)"] {
        assert!(
            detail(stderr).starts_with("Antigravity requires IPv6 socket support."),
            "{stderr}"
        );
    }
    for stderr in [
        "XAF_INET6",
        "AF_INET6_OLD",
        "enforce_kernel_ipv6_supporting",
        "af_inet6",
    ] {
        assert_eq!(
            detail(stderr),
            "The downloaded Antigravity runtime could not start in this environment.",
            "{stderr}"
        );
    }
}

#[cfg(test)]
mod tests;
