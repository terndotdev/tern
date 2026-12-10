//! The bridge's managed Codex installer, backed by the same Rust service for
//! every instance in this server. Scope leases outlive individual RPC calls.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use serde_json::{Value, json};
use tern_server_codex::installation::{Error, Executable, Installer, Lease, LocalCodex, Target};
use tokio::sync::OnceCell;

use super::bridge;

pub(super) struct NativeInstallation {
    base: PathBuf,
    target: Target,
    installer: OnceCell<Arc<Installer>>,
    local: LocalCodex,
    leases: Mutex<HashMap<String, Lease>>,
}

impl NativeInstallation {
    pub(super) fn new(base: &Path, environment: &HashMap<String, String>) -> Option<Self> {
        let base = std::path::absolute(base).ok()?;
        Some(Self {
            local: LocalCodex::new(&base, environment),
            base,
            target: Target::current()?,
            installer: OnceCell::new(),
            leases: Mutex::default(),
        })
    }

    async fn service(&self) -> &Arc<Installer> {
        self.installer
            .get_or_init(|| Installer::load(&self.base, self.target))
            .await
    }

    /// A Rust app-server keeps this guard until its process exits, even when
    /// the provider bridge that prepared the launch restarts.
    pub(super) async fn lease(&self, path: &str, version: &str) -> Result<Lease, bridge::RpcError> {
        let lease = self.service().await.acquire().await.map_err(failure)?;
        if lease.executable.path != Path::new(path) || lease.executable.version != version {
            return Err(failure(Error::OfferChanged));
        }
        Ok(lease)
    }

    pub(super) async fn call(
        &self,
        method: &str,
        params: Value,
    ) -> Result<Value, bridge::RpcError> {
        let installer = self.service().await;
        match method {
            "state" => {
                let mut updates = installer.subscribe();
                let previous = params.get("previous");
                loop {
                    let state = json!(*updates.borrow_and_update());
                    let view = json!({"state": state, "offers": installer.offers()});
                    if previous != Some(&view) {
                        return Ok(view);
                    }
                    updates
                        .changed()
                        .await
                        .map_err(|_| failure(Error::NotInstalled))?;
                }
            }
            "local" => Ok(json!(
                self.local
                    .resolve(|_| true)
                    .await
                    .map(|value| executable(&value, false))
            )),
            "managed" => Ok(json!(
                installer
                    .active()
                    .as_ref()
                    .map(|value| executable(value, true))
            )),
            "acquire" => {
                let scope = text(&params, "scope")?;
                let expected = text(&params, "version")?;
                let lease = installer.acquire().await.map_err(failure)?;
                if lease.executable.version != expected {
                    return Err(failure(Error::OfferChanged));
                }
                let value = executable(&lease.executable, true);
                let mut leases = self.leases.lock().unwrap_or_else(PoisonError::into_inner);
                if leases.contains_key(scope) {
                    return Err(invalid());
                }
                leases.insert(scope.to_owned(), lease);
                Ok(value)
            }
            "release" => {
                let scope = text(&params, "scope")?;
                self.leases
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .remove(scope);
                Ok(Value::Null)
            }
            "start" => {
                let approved = text(&params, "version")?;
                let active = params["verifiedVersion"].as_str();
                installer
                    .start_approved(approved, active)
                    .map(|state| json!(state))
                    .map_err(failure)
            }
            "cancel" => Ok(json!(installer.cancel(text(&params, "operationId")?))),
            "remove" => {
                let protected: Vec<PathBuf> =
                    serde_json::from_value(params["protectedPaths"].clone())
                        .map_err(|_| invalid())?;
                installer
                    .remove(protected)
                    .await
                    .map(|state| json!(state))
                    .map_err(failure)
            }
            "lookup" => {
                installer.check_for_update(|_| true).await;
                Ok(Value::Null)
            }
            _ => Err(bridge::RpcError::new(
                bridge::RpcError::METHOD_NOT_FOUND,
                "Unknown Codex installation method.",
            )),
        }
    }

    pub(super) fn bridge_exited(&self) {
        self.leases
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
    }
}

fn executable(value: &Executable, managed: bool) -> Value {
    json!({
        "executablePath": value.path,
        "version": value.version,
        "source": if managed { "managed" } else { "local" },
        "managedVersionDirectory": managed.then(|| value.path.parent()?.parent()).flatten(),
    })
}

fn text<'a>(input: &'a Value, field: &str) -> Result<&'a str, bridge::RpcError> {
    input[field]
        .as_str()
        .filter(|value| !value.is_empty() && value.len() <= 128)
        .ok_or_else(invalid)
}

fn invalid() -> bridge::RpcError {
    bridge::RpcError::new(
        bridge::RpcError::INVALID_PARAMS,
        "Invalid Codex installation request.",
    )
}

fn failure(error: Error) -> bridge::RpcError {
    bridge::RpcError::new(bridge::RpcError::FAILED, error.to_string())
}

#[cfg(all(test, unix))]
mod tests;
