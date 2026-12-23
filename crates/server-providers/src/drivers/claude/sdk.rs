//! Installing the Claude Agent SDK for the adapter's Node program, as the registry's
//! [`Installer`] for Claude (`provider.install.*`).
//!
//! tern ships no copy of the SDK ([`tern_server_claude::sdk`]). An install downloads the pinned
//! tarball from the npm registry, checks its SHA-512 against the lockfile's before reading it,
//! unpacks `package/` into a staging folder beside the install, checks the package is the pinned
//! version, and only then renames it into place, so a failure never leaves half an SDK where the
//! Node program looks. A successful install removes every other version. One install runs at a
//! time; a second start joins it. The person starts it: nothing here runs on its own.

mod files;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError, Weak};

use futures_util::future::BoxFuture;
use futures_util::stream::{self, BoxStream, StreamExt};
use serde_json::{Value, json};
use tern_server_claude::adapter::instance::DRIVER;
use tern_server_claude::pipe::ClaudeSdk;
use tern_server_claude::sdk::{self, Pin};
use tern_server_paths::move_folder;
use tokio::sync::watch;

use crate::install::{InstallError, Installer};
pub use files::Registry;

/// The variable a debug build reads a local registry from, for tests. A release build never
/// reads it.
#[cfg(debug_assertions)]
const REGISTRY_VARIABLE: &str = "TERN_CLAUDE_SDK_REGISTRY";

/// The registry to download from: npm's, or in a debug build a local one `environment` names in
/// `TERN_CLAUDE_SDK_REGISTRY`, so a test never reaches anywhere else.
pub fn registry(environment: &std::collections::HashMap<String, String>) -> Registry {
    #[cfg(debug_assertions)]
    if let Some(url) = environment
        .get(REGISTRY_VARIABLE)
        .filter(|url| url.starts_with("http://127.0.0.1:") || url.starts_with("http://localhost:"))
    {
        return Registry {
            url: url.clone(),
            https_only: false,
        };
    }
    let _ = environment;
    Registry::npm()
}

fn error(operation: &str, detail: impl Into<String>) -> InstallError {
    InstallError {
        operation: operation.into(),
        detail: detail.into(),
    }
}

fn running(state: &Value) -> bool {
    matches!(
        state["phase"].as_str(),
        Some("downloading" | "extracting" | "verifying")
    )
}

/// The SDK's installer, one per server.
pub struct SdkInstaller {
    base_dir: PathBuf,
    pin: Pin,
    registry: Registry,
    /// The Node program, which says whether it finds an SDK of its own in `node_modules`.
    sdk: Arc<dyn ClaudeSdk>,
    state: watch::Sender<Value>,
    /// The running install's operation id and the flag that cancels it.
    running: Mutex<Option<(String, Arc<AtomicBool>)>>,
    me: Weak<SdkInstaller>,
}

impl SdkInstaller {
    /// The installer of the pinned SDK under `base_dir`, downloading from `registry`.
    pub fn new(base_dir: &Path, registry: Registry, sdk: Arc<dyn ClaudeSdk>) -> Arc<Self> {
        Self::with_pin(base_dir, sdk::pin().clone(), registry, sdk)
    }

    /// The installer of `pin` rather than the lockfile's, for tests that serve an SDK of their
    /// own.
    pub fn with_pin(
        base_dir: &Path,
        pin: Pin,
        registry: Registry,
        sdk: Arc<dyn ClaudeSdk>,
    ) -> Arc<Self> {
        Arc::new_cyclic(|me| {
            let installer = Self {
                base_dir: base_dir.to_owned(),
                pin,
                registry,
                sdk,
                state: watch::channel(Value::Null).0,
                running: Mutex::new(None),
                me: me.clone(),
            };
            installer.state.send_replace(installer.idle(None));
            installer
        })
    }

    fn root(&self) -> PathBuf {
        sdk::root(&self.base_dir)
    }

    fn package_folder(&self) -> PathBuf {
        self.root().join(&self.pin.version)
    }

    fn installed(&self) -> bool {
        sdk::version_in(&self.package_folder()).as_deref() == Some(self.pin.version.as_str())
    }

    /// The state with no install running: the server's install, else the SDK the Node program
    /// found beside it (`local`), else none.
    fn idle(&self, local: Option<String>) -> Value {
        let installed = self.installed();
        let (installed_version, source) = match (installed, local) {
            (true, _) => (Some(self.pin.version.clone()), None),
            (false, Some(local)) => (Some(local), Some("local")),
            (false, None) => (None, None),
        };
        json!({
            "driver": DRIVER, "operationId": null, "phase": "idle", "downloadedBytes": 0,
            "totalBytes": null, "version": self.pin.version, "installedVersion": installed_version,
            "source": source, "canRemove": self.root().exists(), "message": null,
        })
    }

    /// The SDK the Node program finds in `node_modules`, when it finds one there.
    async fn local(&self) -> Option<String> {
        let info = self.sdk.sdk().await.ok()?;
        (info.source.as_deref() == Some("local"))
            .then_some(info.version)
            .flatten()
    }

    /// The idle state read again, unless an install runs or the last one ended with words of
    /// its own.
    async fn refresh(&self) {
        let local = self.local().await;
        self.state.send_if_modified(|state| {
            if running(state) || matches!(state["phase"].as_str(), Some("failed" | "cancelled")) {
                return false;
            }
            let next = self.idle(local);
            let changed = next != *state;
            *state = next;
            changed
        });
    }

    fn update(&self, change: impl FnOnce(&mut Value)) {
        self.state.send_modify(change);
    }

    fn start_install(&self) -> Result<Value, InstallError> {
        let mut running_now = self.running.lock().unwrap_or_else(PoisonError::into_inner);
        let current = self.state.borrow().clone();
        if running(&current) && running_now.is_some() {
            return Ok(current);
        }
        let operation = uuid::Uuid::new_v4().to_string();
        let cancel = Arc::new(AtomicBool::new(false));
        let next = json!({
            "driver": DRIVER, "operationId": operation, "phase": "downloading",
            "downloadedBytes": 0, "totalBytes": null, "version": self.pin.version,
            "installedVersion": current["installedVersion"], "source": current["source"],
            "canRemove": false,
            "message": "Downloading the Claude Agent SDK from the npm registry.",
        });
        self.state.send_replace(next.clone());
        *running_now = Some((operation.clone(), cancel.clone()));
        drop(running_now);
        let me = self.me.clone();
        tokio::spawn(async move {
            let Some(installer) = me.upgrade() else {
                return;
            };
            let worker = installer.clone();
            let flag = cancel.clone();
            let result = tokio::task::spawn_blocking(move || worker.install(&flag)).await;
            let ended = match result {
                Ok(Ok(())) => Ok(()),
                Ok(Err(error)) if files::is_cancelled(&error) => Err((
                    "cancelled",
                    "Installation cancelled. Nothing was changed.".to_owned(),
                )),
                Ok(Err(error)) => Err(("failed", error.detail)),
                Err(_) => Err((
                    "failed",
                    "Could not finish installing the Claude Agent SDK. Check free disk space and folder permissions, then try again."
                        .to_owned(),
                )),
            };
            installer.finish(&operation, ended).await;
        });
        Ok(next)
    }

    /// Ends operation `operation`: the state as it is now on success, or the phase and words of
    /// the failure.
    async fn finish(&self, operation: &str, ended: Result<(), (&str, String)>) {
        {
            let mut running = self.running.lock().unwrap_or_else(PoisonError::into_inner);
            if running.as_ref().is_some_and(|(id, _)| id == operation) {
                *running = None;
            }
        }
        let local = match ended {
            Ok(()) => None,
            Err(_) => self.local().await,
        };
        let idle = self.idle(local);
        self.update(|state| {
            if state["operationId"] != operation {
                return;
            }
            let mut next = idle;
            next["operationId"] = json!(operation);
            match ended {
                Ok(()) => next["phase"] = json!("succeeded"),
                Err((phase, message)) => {
                    next["phase"] = json!(phase);
                    next["message"] = json!(message);
                }
            }
            *state = next;
        });
    }

    /// Downloads, checks and unpacks the SDK, then puts it in place. Blocks.
    fn install(&self, cancel: &AtomicBool) -> Result<(), InstallError> {
        let root = self.root();
        std::fs::create_dir_all(&root)
            .map_err(|cause| files::write_failed("install", &root, &cause))?;
        let staging = tempfile::Builder::new()
            .prefix(".staging-")
            .tempdir_in(&root)
            .map_err(|cause| files::write_failed("install", &root, &cause))?;
        let archive = staging.path().join("package.tgz");
        let state = self.state.clone();
        let progress = move |received: u64, total: Option<u64>| {
            state.send_modify(|state| {
                state["downloadedBytes"] = json!(received);
                state["totalBytes"] = json!(total);
            });
        };
        files::download(&self.registry, &self.pin, &archive, cancel, &progress)?;
        self.update(|state| {
            state["phase"] = json!("extracting");
            state["message"] = json!("Unpacking the checked Claude Agent SDK.");
        });
        let package = staging.path().join("package");
        std::fs::create_dir(&package)
            .map_err(|cause| files::write_failed("extract", &root, &cause))?;
        files::unpack(&archive, &package, cancel)?;
        self.update(|state| {
            state["phase"] = json!("verifying");
            state["message"] = json!("Checking the unpacked Claude Agent SDK.");
        });
        if sdk::version_in(&package).as_deref() != Some(self.pin.version.as_str()) {
            return Err(error(
                "verify",
                format!(
                    "The downloaded package is not {} {}, so nothing was installed.",
                    sdk::PACKAGE,
                    self.pin.version
                ),
            ));
        }
        if cancel.load(Ordering::Relaxed) {
            return Err(error("cancel", ""));
        }
        self.publish(&package, staging.path())?;
        drop(staging);
        self.remove_others();
        Ok(())
    }

    /// Moves the checked `package` into place. A whole install already there is kept; anything
    /// else there is moved aside into `staging` first and put back if the move fails.
    fn publish(&self, package: &Path, staging: &Path) -> Result<(), InstallError> {
        let destination = self.package_folder();
        let failed = || {
            error(
                "activate",
                "Could not put the Claude Agent SDK in place. Nothing was changed. Try again.",
            )
        };
        if std::fs::symlink_metadata(&destination).is_err() {
            return move_folder(package, &destination).map_err(|_| failed());
        }
        if self.installed() {
            return Ok(());
        }
        let displaced = staging.join("displaced");
        move_folder(&destination, &displaced).map_err(|_| failed())?;
        if move_folder(package, &destination).is_err() {
            let _ = move_folder(&displaced, &destination);
            return Err(failed());
        }
        Ok(())
    }

    /// Removes every other version and any staging folder an install left behind, keeping the
    /// pinned version. Only one install runs at a time, and its own staging folder is gone by
    /// now.
    fn remove_others(&self) {
        let Ok(entries) = std::fs::read_dir(self.root()) else {
            return;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            if name == self.pin.version.as_str() {
                continue;
            }
            let path = entry.path();
            let result = if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                std::fs::remove_dir_all(&path)
            } else {
                std::fs::remove_file(&path)
            };
            if let Err(error) = result {
                tracing::warn!(path = %path.display(), %error, "could not remove an old Claude Agent SDK");
            }
        }
    }
}

impl Installer for SdkInstaller {
    fn state(&self) -> Value {
        self.state.borrow().clone()
    }

    fn changes(&self) -> BoxStream<'static, Value> {
        let Some(me) = self.me.upgrade() else {
            return stream::empty().boxed();
        };
        stream::once(async move {
            me.refresh().await;
            let changes = me.state.subscribe();
            stream::unfold((changes, true), |(mut changes, first)| async move {
                if !first && changes.changed().await.is_err() {
                    return None;
                }
                let state = changes.borrow_and_update().clone();
                Some((state, (changes, false)))
            })
            .boxed()
        })
        .flatten()
        .boxed()
    }

    fn start(&self) -> BoxFuture<'static, Result<Value, InstallError>> {
        let started = self.start_install();
        Box::pin(async move { started })
    }

    fn cancel(&self, operation_id: String) -> BoxFuture<'static, Result<Value, InstallError>> {
        let cancelled = {
            let running = self.running.lock().unwrap_or_else(PoisonError::into_inner);
            match running.as_ref() {
                Some((id, cancel)) if *id == operation_id => {
                    cancel.store(true, Ordering::Relaxed);
                    Ok(self.state())
                }
                _ => Err(error(
                    "cancel",
                    "This installation is no longer running. Refresh its status before cancelling.",
                )),
            }
        };
        Box::pin(async move { cancelled })
    }

    fn remove(&self, _protected: Vec<PathBuf>) -> BoxFuture<'static, Result<(), InstallError>> {
        let me = self.me.upgrade();
        Box::pin(async move {
            let Some(me) = me else {
                return Ok(());
            };
            if me
                .running
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .is_some()
            {
                return Err(error(
                    "remove",
                    "The Claude Agent SDK is being installed. Wait for it to finish, then remove it.",
                ));
            }
            let root = me.root();
            let removed =
                tokio::task::spawn_blocking(move || match std::fs::remove_dir_all(&root) {
                    Err(cause) if cause.kind() != std::io::ErrorKind::NotFound => Err(cause),
                    _ => Ok(()),
                })
                .await;
            if !matches!(removed, Ok(Ok(()))) {
                return Err(error(
                    "remove",
                    "Could not remove the Claude Agent SDK. Check the folder's permissions, then try again.",
                ));
            }
            let local = me.local().await;
            me.state.send_replace(me.idle(local));
            Ok(())
        })
    }

    fn check_for_update(&self) -> BoxFuture<'static, ()> {
        // The version is pinned by the lockfile tern was built with, so there is nothing newer
        // to look for.
        Box::pin(async {})
    }

    /// The SDK serves every Claude instance, whatever `claude` it runs.
    fn custom_executable(&self, _config: &Value) -> bool {
        false
    }

    fn refreshes_models_after_install(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests;
