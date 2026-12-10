//! The managed Codex runtime as the registry's installer (`CodexInstallation` in the bridge's
//! `codexInstallation.ts`, over `tern-server-codex`'s installer): the state with the version the
//! manifest supports, a start that adopts a supported Codex on `PATH`, and the instances checked
//! again when the installed version changes.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError, Weak};

use futures_util::future::BoxFuture;
use futures_util::stream::{self, BoxStream, StreamExt};
use serde_json::{Value, json};
use tern_server_codex::installation::{Executable, Installer as Runtime};
use tern_server_codex::provider::install::{Installs, local_state, running, view};

use super::{CodexDriver, KIND};
use crate::driver::Host;
use crate::install::{InstallError, Installer};
use crate::registry::Registry;

fn error(operation: &str, detail: impl Into<String>) -> InstallError {
    InstallError {
        operation: operation.into(),
        detail: detail.into(),
    }
}

/// Said where OpenAI publishes no Codex for this machine.
fn unpublished() -> String {
    let platform = match std::env::consts::OS {
        "macos" => "darwin",
        "windows" => "win32",
        other => other,
    };
    let arch = match std::env::consts::ARCH {
        "aarch64" => "arm64",
        "x86_64" => "x64",
        other => other,
    };
    format!(
        "OpenAI does not publish a Codex runtime for {platform}-{arch}. Use a supported remote environment or a custom executable."
    )
}

/// The state with nothing installed and no installer on this machine.
fn idle() -> Value {
    json!({
        "driver": KIND, "operationId": null, "phase": "idle", "downloadedBytes": 0,
        "totalBytes": null, "version": null, "installedVersion": null, "executablePath": null,
        "source": null, "canRemove": false, "message": null,
    })
}

#[derive(Clone)]
pub(super) struct CodexInstaller {
    installs: Arc<Installs>,
    /// The supported Codex on `PATH` last found, which the state shows as installed.
    local: Arc<Mutex<Option<Executable>>>,
}

impl CodexInstaller {
    async fn refresh_local(&self) -> Option<Executable> {
        let local = self.installs.local().await;
        *self.local.lock().unwrap_or_else(PoisonError::into_inner) = local.clone();
        local
    }

    fn shown(&self, runtime: &Runtime, state: Value) -> Value {
        let installs = self.installs.clone();
        let local = self
            .local
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        view(state, &runtime.offers(), local.as_ref(), &move |version| {
            installs.supported(version)
        })
    }

    fn current(runtime: &Runtime) -> Value {
        serde_json::to_value(runtime.subscribe().borrow().clone()).unwrap_or_else(|_| idle())
    }
}

impl Installer for CodexInstaller {
    fn state(&self) -> Value {
        match self.installs.loaded() {
            Some(runtime) => self.shown(runtime, Self::current(runtime)),
            None => idle(),
        }
    }

    fn changes(&self) -> BoxStream<'static, Value> {
        let this = self.clone();
        stream::once(async move {
            this.refresh_local().await;
            let Some(runtime) = this.installs.installer().await.cloned() else {
                return stream::once(async { idle() }).boxed();
            };
            let changes = runtime.subscribe();
            stream::unfold(
                (this, runtime, changes, true),
                |(this, runtime, mut changes, first)| async move {
                    if !first && changes.changed().await.is_err() {
                        return None;
                    }
                    let state = serde_json::to_value(changes.borrow_and_update().clone())
                        .unwrap_or_else(|_| idle());
                    // An install or a removal may have changed what `PATH` finds.
                    if !running(&state) {
                        this.refresh_local().await;
                    }
                    let shown = this.shown(&runtime, state);
                    Some((shown, (this, runtime, changes, false)))
                },
            )
            .boxed()
        })
        .flatten()
        .boxed()
    }

    fn start(&self) -> BoxFuture<'static, Result<Value, InstallError>> {
        let this = self.clone();
        Box::pin(async move {
            let Some(runtime) = this.installs.installer().await.cloned() else {
                return Err(error("start", unpublished()));
            };
            let state = Self::current(&runtime);
            if running(&state) {
                return Ok(state);
            }
            if let Some(local) = this.refresh_local().await {
                return Ok(local_state(state, &local));
            }
            let Some(offer) = runtime
                .offers()
                .into_iter()
                .find(|offer| this.installs.supported(&offer.version))
            else {
                return Err(error(
                    "start",
                    "No supported managed Codex release is available.",
                ));
            };
            let installed = state["installedVersion"]
                .as_str()
                .filter(|installed| this.installs.supported(installed));
            runtime
                .start_approved(&offer.version, installed)
                .map(|started| serde_json::to_value(started).unwrap_or_else(|_| idle()))
                .map_err(|failure| error("start", failure.to_string()))
        })
    }

    fn cancel(&self, operation_id: String) -> BoxFuture<'static, Result<Value, InstallError>> {
        let this = self.clone();
        Box::pin(async move {
            let stale = || {
                error(
                    "cancel",
                    "This installation is no longer current. Refresh its status before cancelling.",
                )
            };
            let runtime = this.installs.installer().await.cloned().ok_or_else(stale)?;
            if runtime.subscribe().borrow().operation_id.as_deref() != Some(operation_id.as_str()) {
                return Err(stale());
            }
            let state =
                serde_json::to_value(runtime.cancel(&operation_id)).unwrap_or_else(|_| idle());
            Ok(this.shown(&runtime, state))
        })
    }

    fn remove(&self, protected: Vec<PathBuf>) -> BoxFuture<'static, Result<(), InstallError>> {
        let this = self.clone();
        Box::pin(async move {
            let Some(runtime) = this.installs.installer().await.cloned() else {
                return Ok(());
            };
            runtime
                .remove(protected)
                .await
                .map_err(|failure| error("remove", failure.to_string()))?;
            this.refresh_local().await;
            Ok(())
        })
    }

    fn check_for_update(&self) -> BoxFuture<'static, ()> {
        let this = self.clone();
        Box::pin(async move {
            if this.refresh_local().await.is_some() {
                return;
            }
            if let Some(runtime) = this.installs.installer().await.cloned() {
                let installs = this.installs.clone();
                runtime
                    .check_for_update(move |version| installs.supported(version))
                    .await;
            }
        })
    }

    fn admit(&self, config: &Value) -> Result<(), String> {
        if config["setupMode"] == "managed" {
            Ok(())
        } else {
            Err("Choose managed setup to install Codex in tern.".into())
        }
    }

    fn custom_executable(&self, config: &Value) -> bool {
        config["binaryPath"]
            .as_str()
            .map(str::trim)
            .is_some_and(|path| !path.is_empty() && path != "codex")
    }
}

impl CodexDriver {
    /// The installer of managed Codex, for the registry's `Installation`.
    pub fn installer(&self, host: &Arc<Host>) -> Arc<dyn Installer> {
        self.shared.init(host);
        Arc::new(CodexInstaller {
            installs: self.shared.installs(),
            local: Arc::default(),
        })
    }

    /// Checks every Codex instance again when the installed Codex changes version (the bridge's
    /// `providers.ts`), a supported one on `PATH` included.
    pub fn refresh_on_installed_version(&self, host: &Arc<Host>, registry: Weak<Registry>) {
        let mut changes = self.installer(host).changes();
        tokio::spawn(async move {
            let Some(first) = changes.next().await else {
                return;
            };
            let mut installed = first["installedVersion"].clone();
            while let Some(state) = changes.next().await {
                if state["installedVersion"] == installed {
                    continue;
                }
                installed = state["installedVersion"].clone();
                let Some(registry) = registry.upgrade() else {
                    return;
                };
                let codex: Vec<String> = registry
                    .live()
                    .into_iter()
                    .filter(|(_, entry, _)| entry["driver"] == KIND)
                    .map(|(id, _, _)| id)
                    .collect();
                for id in codex {
                    registry.refresh_instance(&id).await;
                }
            }
        });
    }
}
