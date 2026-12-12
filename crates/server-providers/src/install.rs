//! Installing a provider's runtime for tern to manage (`providerInstallation.ts`): the
//! `provider.install.*` calls, routed to the installer of the instance's driver.
//!
//! An installation belongs to a driver, not an instance: every instance of the driver without an
//! executable of its own runs the one managed runtime. So an install that finishes refreshes the
//! models of each such instance, and a removal refreshes every instance of the driver.

pub mod gate;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use futures_util::future::BoxFuture;
use futures_util::stream::{BoxStream, StreamExt};
use serde_json::Value;

use tern_server_provider::instance_environment::merge_instance_environment;

use crate::auth::SetupError;
use crate::registry::Registry;

/// A failed installation step: what it was doing, and what went wrong in words for the person.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstallError {
    pub operation: String,
    pub detail: String,
}

impl InstallError {
    fn for_instance(self, instance_id: &str) -> SetupError {
        SetupError::new(instance_id, &self.operation, &self.detail)
    }
}

/// One driver's managed runtime.
pub trait Installer: Send + Sync + 'static {
    /// The installation's state now (`ProviderInstallState`).
    fn state(&self) -> Value;
    /// The state now, then each change.
    fn changes(&self) -> BoxStream<'static, Value>;
    /// Starts an install or update, or joins the one running; answers the state it starts with.
    fn start(&self) -> BoxFuture<'static, Result<Value, InstallError>>;
    /// Cancels operation `operation_id`.
    fn cancel(&self, operation_id: String) -> BoxFuture<'static, Result<Value, InstallError>>;
    /// Removes the managed runtime, unless it is one of `protected`, an executable an instance
    /// names.
    fn remove(&self, protected: Vec<PathBuf>) -> BoxFuture<'static, Result<(), InstallError>>;
    /// Looks for a newer version in the background.
    fn check_for_update(&self) -> BoxFuture<'static, ()>;
    /// Why an instance with `config` cannot use the managed runtime at all (Codex asks for its
    /// managed setup).
    fn admit(&self, config: &Value) -> Result<(), String> {
        let _ = config;
        Ok(())
    }
    /// Whether `config` names an executable of its own rather than the managed one.
    fn custom_executable(&self, config: &Value) -> bool {
        config["binaryPath"]
            .as_str()
            .is_some_and(|path| !path.trim().is_empty())
    }
    /// Whether a finished install refreshes the models of every instance on the managed runtime.
    fn refreshes_models_after_install(&self) -> bool {
        false
    }
}

/// Finds the executable a command names, as a provider's process would: an explicit path or the
/// first match on the environment's `PATH`.
pub type Resolve = Arc<dyn Fn(&str, &HashMap<String, String>) -> Option<PathBuf> + Send + Sync>;

pub struct Installation {
    registry: Arc<Registry>,
    installers: HashMap<&'static str, Arc<dyn Installer>>,
    resolve: Resolve,
    /// The operation whose end is being watched, so a joined install is checked once.
    watched: Mutex<Option<String>>,
    pub gate: Arc<gate::Gate>,
}

struct Admitted {
    installer: Arc<dyn Installer>,
    driver: String,
}

impl Installation {
    pub fn new(
        registry: Arc<Registry>,
        installers: Vec<(&'static str, Arc<dyn Installer>)>,
        resolve: Resolve,
    ) -> Arc<Self> {
        Arc::new(Self {
            registry,
            installers: installers.into_iter().collect(),
            resolve,
            watched: Mutex::new(None),
            gate: Arc::new(gate::Gate::default()),
        })
    }

    /// The instances' entries as the settings now give them.
    fn entries(&self) -> Vec<(String, Value)> {
        self.registry
            .configured_instances(&self.registry.host().settings())
    }

    /// `requireInstance`: the installer of `instance_id`'s driver, when its config lets it use
    /// one; `managed_only` refuses an instance with an executable of its own.
    fn admit(
        &self,
        instance_id: &str,
        operation: &str,
        managed_only: bool,
    ) -> Result<Admitted, SetupError> {
        let failure = |detail: &str| SetupError::new(instance_id, operation, detail);
        let driver = self
            .registry
            .live()
            .into_iter()
            .find(|(id, _, _)| id == instance_id)
            .and_then(|(_, entry, _)| entry["driver"].as_str().map(str::to_owned));
        let Some((driver, installer)) = driver.and_then(|driver| {
            let installer = self.installers.get(driver.as_str())?.clone();
            Some((driver, installer))
        }) else {
            return Err(failure(
                "Managed installation is not available for this provider instance.",
            ));
        };
        let entries = self.entries();
        let config = entries
            .iter()
            .find(|(id, _)| id == instance_id)
            .map(|(_, entry)| entry["config"].clone())
            .filter(|config| !config.is_null())
            .unwrap_or_else(|| Value::Object(Default::default()));
        let valid = self
            .registry
            .driver(&driver)
            .is_some_and(|driver| driver.check_config(&config).is_ok());
        if !valid {
            return Err(failure("The provider instance configuration is invalid."));
        }
        installer
            .admit(&config)
            .map_err(|detail| failure(&detail))?;
        if managed_only && installer.custom_executable(&config) {
            return Err(failure(
                "This instance uses a custom executable. Clear its binary path to manage installation in tern.",
            ));
        }
        Ok(Admitted { installer, driver })
    }

    /// `provider.install.start`: `{instanceId}`.
    pub async fn start(self: &Arc<Self>, input: &Value) -> Result<Value, SetupError> {
        let instance_id = input["instanceId"].as_str().unwrap_or_default();
        let admitted = self.admit(instance_id, "install", true)?;
        let started = admitted
            .installer
            .start()
            .await
            .map_err(|error| error.for_instance(instance_id))?;
        let operation = started["operationId"].as_str().map(str::to_owned);
        if let Some(operation) =
            operation.filter(|_| admitted.installer.refreshes_models_after_install())
        {
            let first = {
                let mut watched = self
                    .watched
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let first = watched.as_deref() != Some(operation.as_str());
                if first {
                    *watched = Some(operation.clone());
                }
                first
            };
            if first {
                // The install outlives the call, and may finish with every client gone.
                tokio::spawn(after_install(
                    Arc::downgrade(self),
                    admitted.installer.changes(),
                    admitted.driver,
                    operation,
                ));
            }
        }
        Ok(started)
    }

    /// `provider.install.cancel`: `{instanceId, operationId}`.
    pub async fn cancel(&self, input: &Value) -> Result<Value, SetupError> {
        let instance_id = input["instanceId"].as_str().unwrap_or_default();
        let admitted = self.admit(instance_id, "cancel-install", false)?;
        let operation = input["operationId"].as_str().unwrap_or_default().to_owned();
        admitted
            .installer
            .cancel(operation)
            .await
            .map_err(|error| error.for_instance(instance_id))
    }

    /// `provider.install.subscribe`: `{instanceId}`. Watching is when the owner can act on an
    /// update, so the lookup runs then, unless update checks are off.
    pub fn subscribe(&self, input: &Value) -> Result<BoxStream<'static, Value>, SetupError> {
        let instance_id = input["instanceId"].as_str().unwrap_or_default();
        let admitted = self.admit(instance_id, "observe-install", false)?;
        if self.registry.host().settings()["enableProviderUpdateChecks"] == true {
            tokio::spawn(admitted.installer.check_for_update());
        }
        Ok(admitted.installer.changes())
    }

    /// `provider.install.remove`: `{instanceId}`. An executable any instance names stays.
    pub async fn remove(&self, input: &Value) -> Result<Value, SetupError> {
        let instance_id = input["instanceId"].as_str().unwrap_or_default();
        let admitted = self.admit(instance_id, "remove-install", true)?;
        let environment = (self.registry.host().environment)();
        let mut protected = Vec::new();
        for (_, entry) in self.entries() {
            let Some(binary) = entry["config"]["binaryPath"]
                .as_str()
                .map(str::trim)
                .filter(|binary| !binary.is_empty())
            else {
                continue;
            };
            protected.push(PathBuf::from(binary));
            let environment = merge_instance_environment(&entry["environment"], &environment);
            if let Some(resolved) = (self.resolve)(binary, &environment) {
                protected.push(resolved);
            }
        }
        admitted
            .installer
            .remove(protected)
            .await
            .map_err(|error| error.for_instance(instance_id))?;
        let same_driver: Vec<(String, Arc<dyn crate::driver::Instance>)> = self
            .registry
            .live()
            .into_iter()
            .filter(|(_, entry, _)| entry["driver"] == admitted.driver.as_str())
            .map(|(id, _, instance)| (id, instance))
            .collect();
        // What an instance kept from the removed runtime no longer holds.
        for (id, instance) in same_driver {
            instance.invalidate_caches().await;
            self.registry.refresh_instance(&id).await;
        }
        Ok(admitted.installer.state())
    }

    /// `checkManagedRuntimeInstances`: the models of every enabled instance of `driver` on the
    /// managed runtime, read again.
    async fn refresh_managed_runtime(&self, driver: &str) {
        let entries = self.entries();
        let Some(installer) = self.installers.get(driver) else {
            return;
        };
        for (id, entry, instance) in self.registry.live() {
            // Enabled as the instance was built, with its driver's default.
            if entry["driver"] != driver || instance.snapshot().get()["enabled"] != true {
                continue;
            }
            let config = entries
                .iter()
                .find(|(entry_id, _)| *entry_id == id)
                .map(|(_, entry)| entry["config"].clone())
                .unwrap_or(Value::Null);
            if installer.admit(&config).is_err() || installer.custom_executable(&config) {
                continue;
            }
            match instance.refresh_models() {
                Some(refresh) => {
                    if let Err(error) = refresh.await {
                        tracing::warn!(instance_id = %id, %error, "could not read the provider's models after installing it");
                    }
                }
                // An instance with no models of its own to read checks the runtime afresh.
                None => instance.invalidate_caches().await,
            }
            self.registry.refresh_instance(&id).await;
        }
    }
}

/// Waits for operation `operation` to end, and refreshes the managed runtime's instances when it
/// succeeded.
async fn after_install(
    installation: std::sync::Weak<Installation>,
    mut changes: BoxStream<'static, Value>,
    driver: String,
    operation: String,
) {
    while let Some(state) = changes.next().await {
        let same = state["operationId"] == operation.as_str();
        let phase = state["phase"].as_str().unwrap_or_default();
        if same && !matches!(phase, "succeeded" | "failed" | "cancelled") {
            continue;
        }
        if same
            && phase == "succeeded"
            && let Some(installation) = installation.upgrade()
        {
            installation.refresh_managed_runtime(&driver).await;
        }
        return;
    }
}

#[cfg(test)]
mod tests;
