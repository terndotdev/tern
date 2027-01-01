//! Claude's driver (`claudeAgent`, `provider/Drivers/ClaudeDriver.ts`): its status from
//! `claude --version` and a capabilities probe through the Claude agent SDK's pipe, its models
//! from the manifest, the CLI and the instance's custom models, and its usage limits.
//!
//! - **Capabilities.** The probe's answer is kept until the next check, and 5 minutes at most,
//!   when it read the usage limits; a probe that fails may stand in the last good answer once,
//!   without its limits, while the sign-in is the same.
//! - **Sign-in** (tern's own, `docs/server.md` step 7). The account in Claude Code's
//!   `.claude.json` is watched every 2 seconds. When it changes, the kept answers are dropped,
//!   the limits shown are cleared and the instance is checked again; a check or usage read that
//!   began before the change never publishes what it found.
//! - Claude has no sign-in in tern (`setup.canAuthenticate` is false): `claude auth login`
//!   signs in, and `/login` and `/logout` go to Claude Code like any command.
//! - **Other accounts** ([`accounts`], tern's own). The limits of an account not in use are read
//!   with Claude Code in that account's folder, when the person asks.

mod account;
pub mod accounts;
pub(crate) mod models;
mod probe;
pub mod sdk;
mod skills;
mod status;
mod usage;
mod version;

use std::any::Any;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};
use std::time::{Duration, Instant};

use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tern_server_claude::adapter::instance::{self as claude_instance, Instance as Settings};
use tern_server_claude::homes::Homes;
use tern_server_claude::model::ModelCatalog;
use tern_server_claude::pipe::ClaudeSdk;
use tern_server_claude::usage::limits::ScopedLimitNames;
use tern_server_paths::programs;

use crate::driver::{CreateInput, Driver, Host, Instance, Metadata, UsageAccess};
use crate::snapshot::{Check, ManagedSnapshot, UsageProbe};
use crate::usage_limits::{self, Report, Unavailable};

use account::SignInWatch;
use models::CustomModel;
use probe::{Capabilities, ProbeFailure};
use status::{Lists, Probe};

pub use tern_server_claude::adapter::instance::DRIVER;

/// The longest a probe that read the usage limits is kept (`CAPABILITIES_PROBE_TTL`). Past
/// upstream, it is kept no longer than the time between the checks the user set, or those in
/// between would say again what the last one read.
const CAPABILITIES_TTL: Duration = Duration::from_secs(5 * 60);
/// How many times a check runs again when the sign-in changes under it.
const CHECK_ATTEMPTS: usize = 3;

fn now() -> String {
    tern_server_wire::time::format_iso(jiff::Timestamp::now())
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Claude's driver. Its probes go through `sdk`, the pipe the adapter's sessions also use, and
/// keep out of each other's way in `homes`, where those sessions say what they run.
pub struct ClaudeDriver {
    sdk: Arc<dyn ClaudeSdk>,
    homes: Arc<Homes>,
}

impl ClaudeDriver {
    pub fn new(sdk: Arc<dyn ClaudeSdk>, homes: Arc<Homes>) -> Self {
        Self { sdk, homes }
    }
}

impl Driver for ClaudeDriver {
    fn kind(&self) -> &'static str {
        DRIVER
    }

    fn metadata(&self) -> Metadata {
        Metadata {
            display_name: "Claude",
            snapshot_omits_display_name: false,
            has_default_instance: true,
            enabled_by_default: true,
            receives_custom_skills: true,
        }
    }

    fn create(&self, input: CreateInput) -> BoxFuture<'static, Result<Arc<dyn Instance>, String>> {
        let built = ClaudeInstance::build(input, self.sdk.clone(), self.homes.clone());
        Box::pin(async move { built.map(|instance| instance as Arc<dyn Instance>) })
    }
}

/// A kept probe answer.
struct Kept {
    generation: u64,
    epoch: u64,
    usage_access: bool,
    made: Instant,
    /// Whether it may answer later checks, for [`Shared::keeps_probe_for`].
    lasts: bool,
    answer: Result<Capabilities, ProbeFailure>,
}

/// What an instance's checks share.
struct Shared {
    instance_id: String,
    display_name: Option<String>,
    accent_color: Option<String>,
    enabled: bool,
    /// The `providerInstances` entry `settings` was read from.
    entry: Value,
    settings: Settings,
    custom_models: Vec<CustomModel>,
    host: Arc<Host>,
    sdk: Arc<dyn ClaudeSdk>,
    homes: Arc<Homes>,
    usage_access: UsageAccess,
    continuation_key: String,
    account_path: PathBuf,
    sign_in: SignInWatch,
    names: Mutex<ScopedLimitNames>,
    kept: tokio::sync::Mutex<Option<Kept>>,
    /// Moves when kept answers are dropped, so an answer probed before is not kept.
    epoch: AtomicU64,
    /// The last good answer and the sign-in generation it was probed under.
    last_good: Mutex<Option<(Capabilities, u64)>>,
    snapshot: OnceLock<Weak<ManagedSnapshot>>,
}

/// The live Claude instance `instance` is, when it is one.
pub fn claude_instance(instance: &Arc<dyn Instance>) -> Option<&ClaudeInstance> {
    instance.as_any().downcast_ref::<ClaudeInstance>()
}

/// A live Claude instance.
pub struct ClaudeInstance {
    shared: Arc<Shared>,
    snapshot: Arc<ManagedSnapshot>,
    watch: Option<tokio::task::AbortHandle>,
}

impl ClaudeInstance {
    fn build(
        input: CreateInput,
        sdk: Arc<dyn ClaudeSdk>,
        homes: Arc<Homes>,
    ) -> Result<Arc<Self>, String> {
        let mut config = input.config;
        if let Some(config) = config.as_object_mut() {
            config.insert("enabled".into(), json!(input.enabled));
        }
        let entry = json!({ "driver": DRIVER, "config": config, "environment": input.environment });
        let host_environment = (input.host.environment)();
        let settings = claude_instance::resolve(&input.instance_id, &entry, &host_environment)
            .ok_or("the instance does not read as Claude's")?;
        let own_home = settings
            .environment
            .get("CLAUDE_CONFIG_DIR")
            .and_then(Value::as_str)
            .is_some_and(|dir| !dir.trim().is_empty());
        let account_path = account::config_path(
            own_home.then_some(settings.claude_home.as_str()),
            &settings.home,
        );
        let home = tern_server_paths::canonicalize(&settings.claude_home).map_or_else(
            |_| settings.claude_home.clone(),
            |path| path.display().to_string(),
        );
        let shared = Arc::new(Shared {
            instance_id: input.instance_id.clone(),
            display_name: input.display_name,
            accent_color: input.accent_color,
            enabled: input.enabled,
            custom_models: models::custom_models(&settings.settings.custom_models),
            entry,
            settings,
            host: input.host.clone(),
            sdk,
            homes,
            usage_access: input.usage_access,
            continuation_key: format!("claude:home:{home}"),
            sign_in: SignInWatch::new(account_path.clone()),
            account_path,
            names: Mutex::default(),
            kept: tokio::sync::Mutex::default(),
            epoch: AtomicU64::new(0),
            last_good: Mutex::default(),
            snapshot: OnceLock::new(),
        });
        let check = Arc::new(ClaudeCheck(shared.clone()));
        let snapshot = ManagedSnapshot::new(&input.instance_id, check, input.host);
        let _ = shared.snapshot.set(Arc::downgrade(&snapshot));
        // A turned-off Claude runs nothing, so its sign-in is not watched either.
        let watch = shared
            .enabled
            .then(|| tokio::spawn(watch_sign_in(Arc::downgrade(&shared))).abort_handle());
        Ok(Arc::new(Self {
            shared,
            snapshot,
            watch,
        }))
    }

    /// The catalog the adapter reads for this instance (`scopeClaudeModelCatalog`), from the
    /// manifest now and the instance's custom models.
    pub fn model_catalog(&self) -> ModelCatalog {
        models::resolve(&self.shared.host.manifest)
            .scoped(&self.shared.custom_models)
            .adapter()
    }

    /// The instance's settings and the environment Claude Code runs with.
    pub fn settings(&self) -> &Settings {
        &self.shared.settings
    }

    /// The config folders of the Claude accounts the instance may run with, in use or not.
    pub fn account_homes(&self) -> Vec<PathBuf> {
        let homes = accounts::AccountHomes {
            base_dir: &self.shared.host.base_dir,
            instance: &self.shared.settings,
        };
        homes.all()
    }

    /// Reads the limits of the account signed in to the Claude home `home_path`, or to the
    /// instance's own home without one, as a setting of it would run Claude there. `Err` says
    /// why it was not asked: the folder is not one of the accounts', or Claude is off.
    pub async fn check_account(
        &self,
        home_path: Option<&str>,
    ) -> Result<accounts::Reading, String> {
        let shared = &self.shared;
        if !shared.enabled {
            return Err("Claude is disabled in tern settings.".into());
        }
        let home_path = home_path.map(str::trim).unwrap_or_default();
        let homes = accounts::AccountHomes {
            base_dir: &shared.host.base_dir,
            instance: &shared.settings,
        };
        if !home_path.is_empty() && !homes.allow(home_path) {
            return Err("The folder is not one tern keeps a Claude account in.".into());
        }
        let mut entry = shared.entry.clone();
        entry["config"]["homePath"] = json!(home_path);
        let host_environment = (shared.host.environment)();
        let settings = claude_instance::resolve(&shared.instance_id, &entry, &host_environment)
            .ok_or("the instance does not read as Claude's")?;
        Ok(accounts::read(
            shared.sdk.clone(),
            shared.homes.clone(),
            accounts::on_its_own_sign_in(settings),
            shared.state_dir(),
        )
        .await)
    }

    /// `onUsageLimits`: limits a session reported (`ProviderUsageLimitsReport`), merged into the
    /// snapshot.
    pub fn apply_usage_limits(&self, report: &Value) {
        if let Some(report) = Report::from_value(report) {
            self.snapshot.apply_usage_limits(&report);
        }
    }

    /// The model-scoped weekly allowance the last usage read named, for streamed updates.
    pub fn scoped_limit_names(&self) -> ScopedLimitNames {
        lock(&self.shared.names).clone()
    }
}

impl Instance for ClaudeInstance {
    fn snapshot(&self) -> &Arc<ManagedSnapshot> {
        &self.snapshot
    }

    fn invalidate_caches(&self) -> BoxFuture<'static, ()> {
        self.shared.forget_answers();
        Box::pin(async {})
    }

    fn cli_installed_since(&self) -> bool {
        let host = (self.shared.host.environment)();
        claude_instance::binary::installed_since(
            &self.shared.settings.settings.binary_path,
            programs::home(&host).unwrap_or_default(),
            &host,
        )
    }

    fn skill_folders(&self) -> Vec<PathBuf> {
        vec![skills::folder(&self.shared.settings.claude_home)]
    }

    fn close(&self) {
        if let Some(watch) = &self.watch {
            watch.abort();
        }
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Looks at the sign-in every [`account::POLL`] while the instance lives.
async fn watch_sign_in(shared: Weak<Shared>) {
    loop {
        tokio::time::sleep(account::POLL).await;
        let Some(shared) = shared.upgrade() else {
            return;
        };
        shared.look_at_sign_in(true);
    }
}

struct ClaudeCheck(Arc<Shared>);

impl Check for ClaudeCheck {
    fn initial(&self) -> Value {
        let shared = &self.0;
        let catalog = models::resolve(&shared.host.manifest);
        let models = models::with_custom_models(catalog.all_models(), &shared.custom_models);
        shared.stamp(status::pending(shared.enabled, &now(), models))
    }

    fn check(&self, _defer_failure: bool) -> BoxFuture<'static, Value> {
        let shared = self.0.clone();
        Box::pin(async move {
            let mut attempt = 0;
            loop {
                attempt += 1;
                shared.look_at_sign_in(false);
                let generation = shared.sign_in.generation();
                let snapshot = shared.check().await;
                shared.look_at_sign_in(false);
                // What was found for the account before a change is not shown.
                if shared.sign_in.generation() == generation || attempt == CHECK_ATTEMPTS {
                    return snapshot;
                }
            }
        })
    }

    fn checks_usage(&self) -> bool {
        true
    }

    fn check_usage(&self) -> BoxFuture<'static, UsageProbe> {
        let shared = self.0.clone();
        Box::pin(async move { shared.check_usage().await })
    }

    fn invalidate_usage_cache(&self) -> BoxFuture<'static, ()> {
        self.0.forget_answers();
        Box::pin(async {})
    }
}

impl Shared {
    fn snapshot(&self) -> Option<Arc<ManagedSnapshot>> {
        self.snapshot.get()?.upgrade()
    }

    /// Drops the kept probe answer.
    fn forget_answers(&self) {
        self.epoch.fetch_add(1, Ordering::SeqCst);
    }

    /// Looks at the sign-in. On a change the kept answers and the limits shown go, since they
    /// were the other account's, and with `recheck` a full check is queued.
    fn look_at_sign_in(&self, recheck: bool) {
        if !self.enabled || !self.sign_in.look() {
            return;
        }
        tracing::info!(instance_id = %self.instance_id, "Claude's sign-in changed; checking it again");
        self.forget_answers();
        lock(&self.last_good).take();
        let Some(snapshot) = self.snapshot() else {
            return;
        };
        snapshot.modify(|current| {
            let shown = usage_limits::limits_of(current).is_some();
            usage_limits::set_limits(current, None);
            shown
        });
        if recheck {
            tokio::spawn(async move {
                snapshot.refresh().await;
            });
        }
    }

    /// `withInstanceIdentity`.
    fn stamp(&self, mut snapshot: Value) -> Value {
        snapshot["instanceId"] = json!(self.instance_id);
        snapshot["driver"] = json!(DRIVER);
        if let Some(name) = &self.display_name {
            snapshot["displayName"] = json!(name);
        }
        if let Some(color) = &self.accent_color {
            snapshot["accentColor"] = json!(color);
        }
        snapshot["continuation"] = json!({ "groupKey": self.continuation_key });
        // tern's own: the app signs in with the `claude` the server runs.
        snapshot["binaryPath"] = json!(self.settings.settings.binary_path);
        snapshot
    }

    fn environment(&self) -> HashMap<String, String> {
        self.settings
            .environment
            .iter()
            .filter_map(|(name, value)| Some((name.clone(), value.as_str()?.to_owned())))
            .collect()
    }

    fn variable(&self, name: &str) -> Option<&str> {
        self.settings.environment.get(name)?.as_str()
    }

    fn state_dir(&self) -> String {
        self.host.state_dir.display().to_string()
    }

    fn organization_id(&self) -> Option<String> {
        self.usage_access
            .allowed()
            .then(|| account::organization_id(&self.account_path))
            .flatten()
    }

    /// One status check (`checkClaudeProviderStatus`).
    async fn check(&self) -> Value {
        self.host.manifest.refresh_in_background();
        let catalog = models::resolve(&self.host.manifest);
        let checked_at = now();
        let all_models = || models::with_custom_models(catalog.all_models(), &self.custom_models);
        if !self.enabled {
            return self.stamp(status::pending(false, &checked_at, all_models()));
        }
        let mut environment = self.environment();
        environment.insert("MISE_OFFLINE".into(), "1".into());
        let timeout = probe::timeout(&self.settings, version::TIMEOUT);
        let binary = &self.settings.settings.binary_path;
        let outcome = version::run(binary, &environment, &self.state_dir(), timeout).await;
        if let Some(failure) = status::version_failure(&outcome) {
            let lists = Lists {
                models: all_models(),
                ..Lists::default()
            };
            return self.stamp(status::provider(true, &checked_at, lists, failure));
        }
        let version::Outcome::Exited { version, .. } = outcome else {
            unreachable!("only a clean exit passes the version check");
        };
        let found = self.capabilities().await;
        let capabilities = found.as_ref().ok();
        let reported = models::reported_models(
            &catalog,
            &self.custom_models,
            capabilities.and_then(|found| found.models.as_deref()),
        );
        let mut listed = catalog.models_for_version(version.as_deref());
        listed.extend(reported.models);
        let caps = capabilities.and_then(|found| found.effort_caps.clone());
        let listed = models::with_custom_models(listed, &self.custom_models);
        let commands = capabilities.map(|found| found.slash_commands.clone());
        let (skills, hooks) =
            skills::listed(&self.settings.claude_home, &self.host.state_dir).await;
        let lists = Lists {
            models: models::cap_effort(&catalog, listed, caps.as_deref().unwrap_or_default()),
            update_required: catalog.update_required(version.as_deref()),
            slash_commands: probe::dedupe_slash_commands(
                std::iter::once(probe::compact()).chain(commands.into_iter().flatten()),
            ),
            skills,
            hooks,
        };
        let capabilities = match found {
            Ok(capabilities) => capabilities,
            Err(failure) => {
                let probe = status::probe_failure(version, &failure);
                return self.stamp(status::provider(true, &checked_at, lists, probe));
            }
        };
        // First-party account fields cannot vouch for a custom endpoint's credentials.
        let base_url =
            claude_instance::settings_env_text(&self.settings.claude_home, "ANTHROPIC_BASE_URL")
                .or_else(|| self.variable("ANTHROPIC_BASE_URL").map(str::to_owned));
        let endpoint = status::custom_endpoint(base_url.as_deref());
        if endpoint.is_none() && !status::signed_in(&capabilities) {
            self.forget_answers();
            let message =
                status::signed_out_message(self.variable("CLAUDE_CONFIG_DIR"), &self.state_dir());
            let probe = Probe {
                installed: true,
                version,
                status: "error",
                auth: json!({ "status": "unauthenticated" }),
                message: Some(message),
                usage_limits: None,
            };
            return self.stamp(status::provider(true, &checked_at, lists, probe));
        }
        let mut auth = json!({ "status": "authenticated" });
        if let Some(email) = capabilities
            .email
            .as_deref()
            .filter(|email| !email.is_empty())
        {
            auth["email"] = json!(email);
        }
        if let Some(workspace) = &capabilities.workspace_id {
            auth["workspaceId"] = json!(workspace);
        }
        for (key, value) in status::auth_metadata(&capabilities, endpoint.as_deref()) {
            auth[key] = value;
        }
        let usage_limits = self.limits(&capabilities, &checked_at);
        let probe = Probe {
            installed: true,
            message: catalog.upgrade_message(version.as_deref()),
            version,
            status: "ready",
            auth,
            usage_limits: Some(usage_limits),
        };
        let mut snapshot = status::provider(true, &checked_at, lists, probe);
        // Claude Code lists gateway models only while its gateway cache holds this base URL,
        // and then all of them; otherwise its list says nothing of what else runs.
        if !reported.has_non_catalog_models {
            snapshot["modelsIncomplete"] = json!(true);
        }
        self.stamp(snapshot)
    }

    /// The limits a probe read, recording the overage bucket it names for streamed updates
    /// (`recordClaudeUsageResponse`).
    fn limits(&self, capabilities: &Capabilities, checked_at: &str) -> Value {
        let Some(response) = &capabilities.usage else {
            return usage_limits::make_unavailable(checked_at, Unavailable::ProbeFailed, None);
        };
        let at = capabilities
            .usage_checked_at
            .as_deref()
            .unwrap_or(checked_at);
        let (limits, names) = usage::limits(response, at);
        *lock(&self.names) = names;
        limits
    }

    /// The machine's capabilities, kept between checks (the capabilities probe cache).
    async fn capabilities(&self) -> Result<Capabilities, ProbeFailure> {
        let requested = Instant::now();
        let mut kept = self.kept.lock().await;
        let generation = self.sign_in.generation();
        let epoch = self.epoch.load(Ordering::SeqCst);
        let usage_access = self.usage_access.allowed();
        if let Some(entry) = kept.as_ref()
            && entry.generation == generation
            && entry.epoch == epoch
            && entry.usage_access == usage_access
            // A probe that finished while this one waited answers it too.
            && (entry.lasts && entry.made.elapsed() < self.keeps_probe_for()
                || entry.made >= requested)
        {
            return entry.answer.clone();
        }
        let (answer, fresh) = match self.probe_machine(usage_access, generation).await {
            Ok((capabilities, fresh)) => (Ok(capabilities), fresh),
            Err(failure) => (Err(failure), false),
        };
        // Only a fresh answer with its limits is kept; anything else is probed again next time.
        let lasts = fresh && answer.as_ref().is_ok_and(|found| found.usage.is_some());
        *kept = Some(Kept {
            generation,
            epoch,
            usage_access,
            made: Instant::now(),
            lasts,
            answer: answer.clone(),
        });
        answer
    }

    /// How long an answer stands, by the settings as they are now, so that less time between the
    /// checks holds for the one kept already.
    fn keeps_probe_for(&self) -> Duration {
        let between_checks = self.host.background_settings().provider_health_interval;
        if between_checks.is_zero() {
            return CAPABILITIES_TTL;
        }
        between_checks.min(CAPABILITIES_TTL)
    }

    /// Probes the CLI and its usage limits, with `settings` its settings too. While a check of
    /// the same folder as another account's runs, as just after a switch to it, it waits.
    async fn probe(
        &self,
        options: serde_json::Map<String, Value>,
        settings: bool,
    ) -> Result<Capabilities, ProbeFailure> {
        let timeout = probe::timeout(&self.settings, probe::TIMEOUT);
        let held = self.homes.check(&self.settings.claude_home);
        // One that hangs must not keep the instance from its status for good.
        let _held = tokio::time::timeout(timeout, held).await.ok();
        probe::run(self.sdk.as_ref(), options, true, settings, timeout).await
    }

    /// Probes the machine, or stands in the last good answer once, without its limits, while
    /// the sign-in and organization are the same. `true` marks a fresh answer.
    async fn probe_machine(
        &self,
        usage_access: bool,
        generation: u64,
    ) -> Result<(Capabilities, bool), ProbeFailure> {
        let options = probe::options(&self.settings, &self.state_dir());
        match self.probe(options, true).await {
            Ok(mut capabilities) => {
                if usage_access {
                    capabilities.workspace_id = account::organization_id(&self.account_path);
                }
                *lock(&self.last_good) = Some((capabilities.clone(), generation));
                Ok((capabilities, true))
            }
            // Without the SDK nothing runs, so an earlier answer cannot stand in.
            Err(ProbeFailure::SdkMissing) => Err(ProbeFailure::SdkMissing),
            Err(failure) => {
                let last = lock(&self.last_good).take();
                match last {
                    Some((last, probed_under))
                        if probed_under == generation
                            && self.organization_id() == last.workspace_id =>
                    {
                        Ok((last.without_usage(), false))
                    }
                    _ => Err(failure),
                }
            }
        }
    }

    /// Reads the usage limits alone, uncached (`checkUsageLimits`).
    async fn check_usage(&self) -> UsageProbe {
        if !self.enabled {
            return UsageProbe::default();
        }
        self.look_at_sign_in(true);
        let generation = self.sign_in.generation();
        let current = self.snapshot().map(|snapshot| snapshot.get());
        let checked_at = now();
        let options = probe::options(&self.settings, &self.state_dir());
        let probed = self.probe(options, false).await;
        self.look_at_sign_in(true);
        // Limits read for the account before a change are not shown; the check it queued
        // reads the new one's.
        if self.sign_in.generation() != generation {
            return UsageProbe::default();
        }
        let Ok(capabilities) = probed else {
            let limits =
                usage_limits::make_unavailable(&checked_at, Unavailable::ProbeFailed, None);
            return UsageProbe {
                limits: Some(limits),
                ..UsageProbe::default()
            };
        };
        let present =
            |value: &Option<String>| value.as_deref().is_some_and(|text| !text.is_empty());
        let saved_oauth = present(&capabilities.subscription_type)
            && !present(&capabilities.api_key_source)
            && self
                .variable("CLAUDE_CODE_OAUTH_TOKEN")
                .is_none_or(|token| token.trim().is_empty());
        let workspace_id = if saved_oauth {
            self.organization_id()
        } else {
            None
        };
        let email = capabilities.email.clone().filter(|email| !email.is_empty());
        let shown = |key: &str| {
            current
                .as_ref()
                .and_then(|current| current["auth"][key].as_str().map(str::to_owned))
        };
        let other = |found: &Option<String>, shown: Option<String>, case: bool| match (found, shown)
        {
            (Some(found), Some(shown)) if case => found.to_lowercase() != shown.to_lowercase(),
            (Some(found), Some(shown)) => *found != shown,
            _ => false,
        };
        if other(&email, shown("email"), true) || other(&workspace_id, shown("workspaceId"), false)
        {
            lock(&self.last_good).take();
            self.forget_answers();
        }
        UsageProbe {
            limits: Some(self.limits(&capabilities, &checked_at)),
            email,
            workspace_id,
            label: None,
        }
    }
}

#[cfg(test)]
mod tests;
