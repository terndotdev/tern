//! What the registry needs of a driver (`ProviderDriver` and `ProviderInstance` in
//! `provider-core/src/server/driver.rs`), and what it gives one (`ProviderHost`).

use std::any::Any;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use futures_util::future::BoxFuture;
use serde_json::Value;
use tern_server_provider::instance_environment::HostEnvironment;
use tern_server_store::settings::{Settings, background_activity};

use crate::auth::AuthFlow;
use crate::background::Background;
use crate::manifest::Manifest;
use crate::snapshot::ManagedSnapshot;

/// How a driver is named and how many instances it allows.
#[derive(Clone, Copy, Debug)]
pub struct Metadata {
    /// The name a snapshot carries when the instance has none of its own.
    pub display_name: &'static str,
    /// A snapshot without a name of its own leaves `displayName` out (the ACP agents).
    pub snapshot_omits_display_name: bool,
    /// Whether a default instance, named after the driver, is listed without settings.
    pub has_default_instance: bool,
    /// The `enabled` an instance has when neither it nor its config says.
    pub enabled_by_default: bool,
    /// Whether the server hands the driver's sessions the skills written in its settings
    /// (`customSkills`). Its snapshots then say `receivesCustomSkills`, and a change to the skills
    /// checks its instances again, so their lists are current.
    pub receives_custom_skills: bool,
}

/// One kind of provider.
pub trait Driver: Send + Sync + 'static {
    fn kind(&self) -> &'static str;
    fn metadata(&self) -> Metadata;
    /// Why an entry of this driver cannot run in tern, when it cannot (`blockedReason`).
    fn blocked(&self, _entry: &Value) -> Option<String> {
        None
    }
    /// Checks the instance's `config`; `Err` holds why it does not read as this driver's.
    fn check_config(&self, _config: &Value) -> Result<(), String> {
        Ok(())
    }
    /// Builds a live instance. `Err` holds why it could not be built.
    fn create(&self, input: CreateInput) -> BoxFuture<'static, Result<Arc<dyn Instance>, String>>;
}

/// What an instance is built from.
pub struct CreateInput {
    pub instance_id: String,
    pub display_name: Option<String>,
    pub accent_color: Option<String>,
    /// The instance's variables, `{name, value, sensitive?}` with literal values.
    pub environment: Value,
    pub enabled: bool,
    /// Whether the user lets tern read the provider's usage files and sign-in, read live.
    pub usage_access: UsageAccess,
    /// The instance's `config`, with saved credentials filled in.
    pub config: Value,
    pub host: Arc<Host>,
}

/// The `usageAccess` of an instance, which changes without rebuilding it.
#[derive(Clone, Default)]
pub struct UsageAccess(Arc<AtomicBool>);

impl UsageAccess {
    pub fn new(allowed: bool) -> Self {
        Self(Arc::new(AtomicBool::new(allowed)))
    }

    pub fn allowed(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }

    pub(crate) fn set(&self, allowed: bool) {
        self.0.store(allowed, Ordering::SeqCst);
    }
}

/// A live provider instance.
pub trait Instance: Send + Sync + 'static {
    /// Its status, models and usage limits on their schedule.
    fn snapshot(&self) -> &Arc<ManagedSnapshot>;
    /// Reads the provider's models again (`refreshModels`), when it lists them itself.
    fn refresh_models(&self) -> Option<BoxFuture<'static, Result<(), String>>> {
        None
    }
    /// Forgets what the driver keeps between checks (`invalidateCaches`).
    fn invalidate_caches(&self) -> BoxFuture<'static, ()> {
        Box::pin(async {})
    }
    /// Its sign-in, when tern can sign in to the provider.
    fn auth(&self) -> Option<Arc<AuthFlow>> {
        None
    }
    /// Whether its CLI, which it did not find when it was built, is now somewhere the driver
    /// looks besides `PATH`, so building it again finds it.
    fn cli_installed_since(&self) -> bool {
        false
    }
    /// The folders its agent reads the user's own global skills from, in its order, for the
    /// settings to read and change them (`tern_server_provider::global_skills`). A new skill goes
    /// to the first. None when tern does not know them, or they are not the user's.
    fn skill_folders(&self) -> Vec<PathBuf> {
        Vec::new()
    }
    /// Stops what the instance runs; called once it leaves the registry.
    fn close(&self) {}
    /// The instance as its driver's own type, for what only that driver serves.
    fn as_any(&self) -> &dyn Any;
}

/// What drivers run on (`ProviderHost`).
pub struct Host {
    /// The server's folder; provider status files are in its `caches`.
    pub base_dir: PathBuf,
    /// `<base>/userdata`, where probes run and the model manifest is kept.
    pub state_dir: PathBuf,
    pub settings: Arc<Settings>,
    pub background: Arc<Background>,
    /// The environment provider CLIs start with: the server's, with what the login shell sets.
    pub environment: HostEnvironment,
    /// Reads the login shell again, so `environment` has what the user installed since.
    pub reread_environment: Arc<dyn Fn() -> BoxFuture<'static, ()> + Send + Sync>,
    /// The version tern-server reports as upstream's, for compatibility ranges.
    pub server_version: String,
    /// The models each driver offers and the provider versions that work.
    pub manifest: Arc<Manifest>,
    /// How often a test has the providers checked, which is more often than a user may.
    #[cfg(test)]
    pub check_every: std::sync::OnceLock<std::time::Duration>,
}

impl Host {
    /// The settings as providers read them: credentials filled in.
    pub fn settings(&self) -> Value {
        self.settings.for_bridge(&self.settings.current())
    }

    /// The background activity settings now.
    pub fn background_settings(&self) -> background_activity::Resolved {
        let settings = background_activity::resolve(&self.settings.current());
        #[cfg(test)]
        let settings = background_activity::Resolved {
            provider_health_interval: self
                .check_every
                .get()
                .copied()
                .unwrap_or(settings.provider_health_interval),
            ..settings
        };
        settings
    }

    /// Where provider status files are kept.
    pub fn status_cache_dir(&self) -> PathBuf {
        self.base_dir.join("caches")
    }
}
