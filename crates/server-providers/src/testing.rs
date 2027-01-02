//! A scripted driver and a host on a scratch folder, for tests of the registry and of what is
//! built on it.

use std::any::Any;
use std::collections::HashMap;
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tern_server_store::settings::Settings;

use crate::auth::{AuthFlow, Authenticator, Binding};
use crate::background::Background;
use crate::driver::{CreateInput, Driver, Host, Instance, Metadata};
use crate::manifest::Manifest;
use crate::snapshot::{Check, ManagedSnapshot, UsageProbe};

/// How long a test waits for what must come. It only stops a test that hangs, so it is far more
/// than a slow computer needs.
pub const PATIENCE: Duration = Duration::from_secs(60);

/// What a scripted check answers: the instance and the number of the check, from 1.
pub type Script = Arc<dyn Fn(&str, usize) -> Value + Send + Sync>;
/// What a scripted usage read answers.
pub type UsageScript = Arc<dyn Fn(&str, usize) -> UsageProbe + Send + Sync>;

/// How a scripted driver checks an instance's config.
pub type ConfigCheck = Arc<dyn Fn(&Value) -> Result<(), String> + Send + Sync>;

/// A driver whose checks answer what its script says.
pub struct FakeDriver {
    pub kind: &'static str,
    pub metadata: Metadata,
    pub script: Script,
    pub usage: Option<UsageScript>,
    /// How many instances it built, and the checks each ran.
    pub created: Arc<AtomicUsize>,
    pub checks: Arc<Mutex<HashMap<String, usize>>>,
    /// How many times an instance read its models again.
    pub model_refreshes: Arc<AtomicUsize>,
    /// The sign-in each instance gets, under the binding key.
    pub auth: Option<(String, Arc<dyn Authenticator>)>,
    /// The config an instance must have, when the driver checks it.
    pub config: Option<ConfigCheck>,
    /// What every instance's [`Instance::cli_installed_since`] says.
    pub installed_off_path: Arc<AtomicBool>,
}

impl FakeDriver {
    pub fn new(
        kind: &'static str,
        script: impl Fn(&str, usize) -> Value + Send + Sync + 'static,
    ) -> Self {
        Self {
            kind,
            metadata: Metadata {
                display_name: "Fake",
                snapshot_omits_display_name: false,
                has_default_instance: true,
                enabled_by_default: true,
                receives_custom_skills: false,
            },
            script: Arc::new(script),
            usage: None,
            created: Arc::default(),
            checks: Arc::default(),
            model_refreshes: Arc::default(),
            auth: None,
            config: None,
            installed_off_path: Arc::default(),
        }
    }

    /// Gives each instance a sign-in by `authenticator`, which instances with the same
    /// `binding_key` share.
    pub fn with_auth(mut self, binding_key: &str, authenticator: Arc<dyn Authenticator>) -> Self {
        self.auth = Some((binding_key.to_owned(), authenticator));
        self
    }

    pub fn with_usage(
        mut self,
        usage: impl Fn(&str, usize) -> UsageProbe + Send + Sync + 'static,
    ) -> Self {
        self.usage = Some(Arc::new(usage));
        self
    }

    /// How many checks instance `id` ran.
    pub fn checks_of(&self, id: &str) -> io::Result<usize> {
        let checks = self.checks.lock().map_err(|_| {
            io::Error::other("Fixture check counts are poisoned. Recreate the fixture.")
        })?;
        Ok(checks.get(id).copied().unwrap_or(0))
    }
}

/// A ready snapshot of `driver`'s instance `id`.
pub fn ready(driver: &str, id: &str, checked_at: &str) -> Value {
    json!({
        "displayName": "Fake",
        "enabled": true, "installed": true, "version": "1.0.0", "status": "ready",
        "auth": { "status": "authenticated" }, "checkedAt": checked_at,
        "models": [], "slashCommands": [], "skills": [],
        "instanceId": id, "driver": driver,
    })
}

struct FakeCheck {
    id: String,
    driver: &'static str,
    enabled: bool,
    script: Script,
    usage: Option<UsageScript>,
    checks: Arc<Mutex<HashMap<String, usize>>>,
    reads: AtomicUsize,
}

impl Check for FakeCheck {
    fn initial(&self) -> Value {
        let mut placeholder = ready(self.driver, &self.id, "1970-01-01T00:00:00.000Z");
        placeholder["installed"] = json!(false);
        placeholder["status"] = json!(if self.enabled { "warning" } else { "disabled" });
        placeholder["enabled"] = json!(self.enabled);
        placeholder["auth"] = json!({ "status": "unknown" });
        placeholder
    }

    fn check(&self, _defer_failure: bool) -> BoxFuture<'static, Value> {
        let count = if let Ok(mut checks) = self.checks.lock() {
            let count = checks.entry(self.id.clone()).or_default();
            *count += 1;
            *count
        } else {
            let mut failure = self.initial();
            failure["message"] = json!("Fixture check counts are poisoned. Recreate the fixture.");
            return Box::pin(async move { failure });
        };
        let answer = (self.script)(&self.id, count);
        Box::pin(async move { answer })
    }

    fn checks_usage(&self) -> bool {
        self.usage.is_some()
    }

    fn check_usage(&self) -> BoxFuture<'static, UsageProbe> {
        let count = self.reads.fetch_add(1, Ordering::SeqCst) + 1;
        let answer = self
            .usage
            .as_ref()
            .map(|usage| usage(&self.id, count))
            .unwrap_or_default();
        Box::pin(async move { answer })
    }
}

struct FakeInstance {
    snapshot: Arc<ManagedSnapshot>,
    auth: Option<Arc<AuthFlow>>,
    models: Arc<AtomicUsize>,
    installed_off_path: Arc<AtomicBool>,
}

impl Instance for FakeInstance {
    fn snapshot(&self) -> &Arc<ManagedSnapshot> {
        &self.snapshot
    }

    fn auth(&self) -> Option<Arc<AuthFlow>> {
        self.auth.clone()
    }

    fn refresh_models(&self) -> Option<BoxFuture<'static, Result<(), String>>> {
        self.models.fetch_add(1, Ordering::SeqCst);
        Some(Box::pin(async { Ok(()) }))
    }

    fn cli_installed_since(&self) -> bool {
        self.installed_off_path.load(Ordering::SeqCst)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

impl Driver for FakeDriver {
    fn kind(&self) -> &'static str {
        self.kind
    }

    fn metadata(&self) -> Metadata {
        self.metadata
    }

    fn check_config(&self, config: &Value) -> Result<(), String> {
        self.config.as_ref().map_or(Ok(()), |check| check(config))
    }

    fn create(&self, input: CreateInput) -> BoxFuture<'static, Result<Arc<dyn Instance>, String>> {
        self.created.fetch_add(1, Ordering::SeqCst);
        let check = Arc::new(FakeCheck {
            id: input.instance_id.clone(),
            driver: self.kind,
            enabled: input.enabled,
            script: self.script.clone(),
            usage: self.usage.clone(),
            checks: self.checks.clone(),
            reads: AtomicUsize::new(0),
        });
        let auth = self.auth.as_ref().map(|(key, authenticator)| {
            let binding = Binding {
                owner: "provider".into(),
                key: key.clone(),
            };
            AuthFlow::new(&input.instance_id, binding, authenticator.clone())
        });
        let models = self.model_refreshes.clone();
        let installed_off_path = self.installed_off_path.clone();
        let snapshot = ManagedSnapshot::new(&input.instance_id, check, input.host);
        Box::pin(async move {
            Ok(Arc::new(FakeInstance {
                snapshot,
                auth,
                models,
                installed_off_path,
            }) as Arc<dyn Instance>)
        })
    }
}

/// The environment of a user whose home is `home` and who runs the programs in `bin`.
pub fn environment(bin: &Path, home: &Path) -> io::Result<HashMap<String, String>> {
    let path = std::env::join_paths([bin, "/usr/bin".as_ref(), "/bin".as_ref()])
        .map_err(io::Error::other)?;
    let home = home.display().to_string();
    let mut environment = HashMap::from([
        ("PATH".to_owned(), path.to_string_lossy().into_owned()),
        ("HOME".to_owned(), home.clone()),
        ("USERPROFILE".to_owned(), home),
    ]);
    // Windows' programs do not start without it. There is none elsewhere.
    if let Ok(windows) = std::env::var("SystemRoot") {
        environment.insert("SystemRoot".to_owned(), windows);
    }
    Ok(environment)
}

/// A host on `dir`, with `settings` written as the settings file.
pub fn host(dir: &Path, settings: &Value) -> io::Result<Arc<Host>> {
    let state = dir.join("userdata");
    std::fs::create_dir_all(&state)?;
    std::fs::write(state.join("settings.json"), settings.to_string())?;
    Ok(Arc::new(Host {
        base_dir: dir.to_owned(),
        state_dir: state.clone(),
        settings: Settings::open(state.join("settings.json")),
        background: Arc::new(Background::default()),
        environment: Arc::new(HashMap::new),
        reread_environment: Arc::new(|| Box::pin(async {})),
        server_version: "0.1.13".into(),
        manifest: Manifest::new(
            state,
            Arc::new(|| Box::pin(async { None })),
            Arc::new(|| false),
        ),
        #[cfg(test)]
        check_every: Default::default(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_reports_a_directory_creation_failure() {
        let file = tempfile::NamedTempFile::new().unwrap();
        assert!(host(file.path(), &json!({})).is_err());
    }
}
