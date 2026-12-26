//! Google Antigravity's driver (upstream's `AntigravityDriver.ts`, with tern's existing mode from
//! `bridge/src/antigravityLocal.ts`): an instance's status, models, usage limits and the
//! registry's side of its sessions.
//!
//! - **Existing mode** (`setupMode: "existing"`, the default on the desktop-owned server):
//!   the user's own `agy` on `PATH` or at `binaryPath`, with the sign-in and the `~/.gemini`
//!   the user has in a terminal. Each check reads `agy --version` and the user's sign-in, which
//!   only the user changes: from here, or in a terminal.
//! - **Managed mode**: tern's profile under `<base>/userdata/providers/antigravity/<key>`, its
//!   own sign-in, and the executable the installation resolves. A check never starts agy, a
//!   one-file bundle that unpacks about 1 GB a launch: only a session, a sign-in or a model
//!   refresh proves the sign-in and lists the models.
//!
//! - [`settings`]: the instance's settings and the folders they give.
//! - [`status`]: the status between checks, as sessions and checks change it.
//! - [`probe`]: what a check reads without a session, and the versions this server refuses.
//! - [`installation`]: the executable a managed instance runs, and [`installer`] installs.
//! - [`keychain`]: the user's sign-in in the OS credential store.
//! - [`catalog`]: the model list a throwaway session reads.
//! - [`sessions`]: the spawn and version check the ACP adapter asks for, under leases.
//! - [`signin`]: an instance's sign-in, and a managed one's sign-out.
//! - [`usage`], [`limits`]: usage limits through `agy usage --json`.
//! - `text`: text generation in a throwaway session that may only answer.

pub(crate) mod catalog;
mod identity;
pub(crate) mod installation;
pub(crate) mod installer;
mod keychain;
pub(crate) mod limits;
pub(crate) mod probe;
pub(crate) mod sessions;
pub(crate) mod settings;
pub(crate) mod signin;
pub(crate) mod status;
mod text;
pub(crate) mod usage;

use std::any::Any;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};
use std::time::Duration;

use futures_util::future::BoxFuture;
use serde_json::{Value, json};

use crate::auth::{AuthFlow, Binding};
use crate::driver::{CreateInput, Driver, Host, Instance, Metadata};
use crate::install::Installer;
use crate::snapshot::{Check, ManagedSnapshot, UsageProbe};
use installation::Installation;
use installer::release::Releases;
use probe::{LocalAuth, Rejections, Update};
use settings::{Mode, Settings};
use status::{Probe, Status};
use tern_server_acp_antigravity::host::AntigravityHost;
use tern_server_acp_antigravity::native::runtime_temp::retire_runtime_temp_dirs;
use tern_server_acp_antigravity::profile::{BrowserHelper, skill_folders};
use tern_server_paths::programs;
use tern_server_provider::custom_skills;

pub use keychain::login_keychain;
pub use probe::KeychainReader;

pub const DRIVER: &str = "antigravity";
const HEALTH_CHECK_TIMEOUT: Duration = Duration::from_secs(90);
const PROBE_TIMEOUT_VARIABLE: &str = "TERN_ANTIGRAVITY_PROBE_TIMEOUT_MS";

/// The existing mode's stored sign-ins agy refused, by digest.
#[derive(Debug, Default)]
struct Refusal {
    /// Refused, until the user signs in again or asks to try it once more.
    refused: Option<String>,
    /// Being tried once more by the user's retry, which alone reads it until the retry ends.
    retrying: Option<String>,
}
/// How long to wait before reading a sign-in that just went missing again: a Keychain lookup can
/// miss for a moment, and agy rewrites its token file in place.
const SIGN_IN_REREAD_DELAYS: [Duration; 2] =
    [Duration::from_millis(150), Duration::from_millis(400)];

/// What the server gives the driver.
pub struct Options {
    /// What agy runs instead of a browser: tern-server's `antigravity-browser-helper`.
    pub browser_helper: BrowserHelper,
    /// The Keychain entry of the user's own agy, read in the existing mode.
    pub keychain: Option<KeychainReader>,
    /// `clientInfo.version` of the runtimes the registry starts.
    pub client_version: String,
}

/// What every instance of the driver shares.
pub(crate) struct Shared {
    pub installation: Arc<Installation>,
    pub leases: Arc<sessions::Leases>,
    pub options: Options,
    /// The live instances, for what the ACP adapter asks by instance id.
    cores: Mutex<HashMap<String, Weak<Core>>>,
    google_logins: identity::Logins,
}

impl Shared {
    pub(crate) fn core(&self, instance_id: &str) -> Option<Arc<Core>> {
        lock(&self.cores).get(instance_id)?.upgrade()
    }
}

pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Antigravity's driver.
pub struct AntigravityDriver {
    shared: Arc<Shared>,
}

impl AntigravityDriver {
    pub fn new(host: &Host, options: Options) -> Arc<Self> {
        Arc::new(Self {
            shared: Arc::new(Shared {
                installation: Installation::new(&host.base_dir, host.manifest.clone()),
                leases: Arc::default(),
                options,
                cores: Mutex::default(),
                google_logins: identity::Logins::default(),
            }),
        })
    }

    /// What the ACP adapter's Antigravity flavor asks of the registry.
    pub fn sessions(&self) -> Arc<dyn AntigravityHost> {
        Arc::new(sessions::Sessions {
            shared: self.shared.clone(),
        })
    }

    /// The managed runtime's installer, from Google's releases. It reads the installation's
    /// state at once, so build it once per server.
    pub fn installer(&self, host: Arc<Host>) -> Arc<dyn Installer> {
        let validate = installer::acp_validator(
            host.clone(),
            self.shared.options.browser_helper.clone(),
            self.shared.options.client_version.clone(),
        );
        self.installer_with(host, Releases::default(), validate)
    }

    pub(crate) fn installer_with(
        &self,
        host: Arc<Host>,
        releases: Releases,
        validate: installer::Validate,
    ) -> Arc<installer::ManagedInstaller> {
        installer::ManagedInstaller::new(self.shared.installation.clone(), host, releases, validate)
    }
}

impl Driver for AntigravityDriver {
    fn kind(&self) -> &'static str {
        DRIVER
    }

    fn metadata(&self) -> Metadata {
        Metadata {
            display_name: "Antigravity",
            snapshot_omits_display_name: false,
            has_default_instance: true,
            enabled_by_default: false,
            receives_custom_skills: true,
        }
    }

    fn check_config(&self, config: &Value) -> Result<(), String> {
        settings::check(config)
    }

    fn create(&self, input: CreateInput) -> BoxFuture<'static, Result<Arc<dyn Instance>, String>> {
        let shared = self.shared.clone();
        Box::pin(async move {
            let _registration = shared.google_logins.complete.lock().await;
            let host_environment = (input.host.environment)();
            let settings = Settings::read(
                &input.instance_id,
                &input.config,
                &input.environment,
                &host_environment,
                &input.host.state_dir,
            );
            let managed = settings.mode == Mode::Managed;
            if managed {
                // Leftovers of a runtime killed mid-run; their deletion runs off the start.
                for directory in [
                    settings.runtime_temp.clone(),
                    settings.profile.join("antigravity-acp").join("tmp"),
                ] {
                    let retired = retire_runtime_temp_dirs(&directory);
                    tokio::task::spawn_blocking(move || retired.remove());
                }
            }
            let (auth_type, auth_label) = if managed {
                (settings.auth.method.clone(), settings.auth.label())
            } else {
                ("oauth-personal".to_owned(), "Google account")
            };
            let remembered = managed.then(|| settings.remembered_modes()).flatten();
            let core = Arc::new_cyclic(|me| Core {
                id: input.instance_id.clone(),
                status: Status::new(input.enabled, &auth_type, auth_label, remembered),
                settings,
                display_name: input.display_name.clone(),
                accent_color: input.accent_color.clone(),
                host: input.host.clone(),
                shared: shared.clone(),
                snapshot: OnceLock::new(),
                local_auth: Mutex::default(),
                google_identity: Mutex::default(),
                refused_sign_in: Mutex::default(),
                local_retry: Mutex::default(),
                latch: Mutex::default(),
                rejections: Mutex::default(),
                usage: Mutex::default(),
                tasks: Mutex::default(),
                auth: OnceLock::new(),
                me: me.clone(),
            });
            let snapshot = ManagedSnapshot::new(
                &input.instance_id,
                Arc::new(CoreCheck(core.clone())),
                input.host.clone(),
            );
            let _ = core.snapshot.set(Arc::downgrade(&snapshot));
            let sign_in = signin::SignIn {
                core: Arc::downgrade(&core),
                method: auth_type,
                label: auth_label,
                uses_browser: !managed || core.settings.auth.uses_browser(),
            };
            let binding = Binding {
                owner: "provider".into(),
                // Every instance on the user's own agy has the one sign-in of the user's.
                key: if managed {
                    format!("{DRIVER}:instance:{}", input.instance_id)
                } else {
                    format!("{DRIVER}:existing")
                },
            };
            let auth = AuthFlow::new(&input.instance_id, binding, Arc::new(sign_in));
            let _ = core.auth.set(Arc::downgrade(&auth));
            lock(&shared.cores).insert(input.instance_id.clone(), Arc::downgrade(&core));
            limits::follow(&core, &snapshot);
            Ok(Arc::new(AntigravityInstance {
                core,
                snapshot,
                auth,
            }) as Arc<dyn Instance>)
        })
    }
}

/// One instance's state, shared by its snapshot's checks, its sessions and its model refresh.
pub(crate) struct Core {
    pub id: String,
    pub settings: Settings,
    display_name: Option<String>,
    accent_color: Option<String>,
    pub host: Arc<Host>,
    pub shared: Arc<Shared>,
    pub status: Status,
    snapshot: OnceLock<Weak<ManagedSnapshot>>,
    /// The existing mode's sign-in, as the last check read it.
    pub local_auth: Mutex<LocalAuth>,
    google_identity: Mutex<Option<identity::SessionIdentity>>,
    /// The existing mode's stored sign-in that agy last refused, and the one the user's retry
    /// is trying. Until the user signs in again a refused sign-in reads as no sign-in, so the
    /// checks that follow neither start agy on it again nor show it as signed in.
    refused_sign_in: Mutex<Refusal>,
    /// The user's retry of the existing mode's sign-in while it runs. Every refresh asked for
    /// meanwhile waits for it, so agy is tried once however many ask at once.
    pub(crate) local_retry: Mutex<Option<catalog::Retry>>,
    /// The existing mode's first model load (`makeInitialCatalogLatch`).
    pub latch: Mutex<catalog::Latch>,
    pub rejections: Mutex<Rejections>,
    pub usage: Mutex<limits::State>,
    pub tasks: Mutex<Vec<tokio::task::AbortHandle>>,
    /// The instance's sign-in, which gates what the registry runs on it.
    pub auth: OnceLock<Weak<AuthFlow>>,
    pub me: Weak<Core>,
}

impl Core {
    pub(crate) fn managed(&self) -> bool {
        self.settings.mode == Mode::Managed
    }

    pub(crate) fn snapshot(&self) -> Option<Arc<ManagedSnapshot>> {
        self.snapshot.get()?.upgrade()
    }

    pub(crate) fn auth_flow(&self) -> Option<Arc<AuthFlow>> {
        self.auth.get()?.upgrade()
    }

    /// `onSignedInElsewhere`: a session proved a sign-in, so a failed or cancelled sign-in no
    /// longer shows.
    pub(crate) fn signed_in_elsewhere(&self) {
        if let Some(flow) = self.auth_flow() {
            flow.signed_in_elsewhere();
        }
    }

    /// The profile agy keeps this instance's sessions in.
    pub(crate) fn profile_directory(&self) -> &Path {
        if self.managed() {
            &self.settings.profile
        } else {
            &self.settings.gemini_home
        }
    }

    /// The folders of the user's own global skills. A managed profile links the user's.
    fn skill_folders(&self) -> Vec<PathBuf> {
        if self.managed() {
            skill_folders(&self.settings.user_home.join(".gemini"))
        } else {
            skill_folders(&self.settings.gemini_home)
        }
    }

    /// What a check reads of agy's configuration, off the runtime. `None` when the disk answers no
    /// sooner than a probe may take.
    async fn configured(&self) -> Option<Configured> {
        let profile = self.profile_directory().to_path_buf();
        let mut folders = self.skill_folders();
        folders.push(custom_skills::agents_skills_dir(&custom_skills::root(
            &self.host.state_dir,
        )));
        let read = tokio::task::spawn_blocking(move || Configured {
            hooks: global_hooks(&profile),
            skills: global_skills(&folders),
            text_generation: text_generation_available(&profile),
        });
        let failure = match tokio::time::timeout(self.probe_timeout(), read).await {
            Ok(Ok(configured)) => return Some(configured),
            Ok(Err(error)) => error.to_string(),
            Err(_) => "the disk took too long".to_owned(),
        };
        tracing::warn!(instance = %self.id, %failure, "Antigravity's hooks and skills were not read.");
        None
    }

    /// The model catalog's default chat model (`defaultModel`).
    pub(crate) fn default_model(&self) -> Option<String> {
        self.host.manifest.catalog(DRIVER)?.default_chat_model
    }

    /// `stampIdentity`: the draft with the catalog's legacy marks and default, the instance's
    /// identity and, in the existing mode, the user's own sign-in.
    pub(crate) fn stamp(&self, mut draft: Value) -> Value {
        crate::manifest::catalog::apply(
            &mut draft,
            self.host.manifest.catalog(DRIVER).as_ref(),
            None,
        );
        draft["instanceId"] = json!(self.id);
        draft["driver"] = json!(DRIVER);
        if let Some(name) = &self.display_name {
            draft["displayName"] = json!(name);
        }
        if let Some(color) = &self.accent_color {
            draft["accentColor"] = json!(color);
        }
        draft["continuation"] = json!({ "groupKey": format!("{DRIVER}:instance:{}", self.id) });
        if self.managed() {
            identity::stamp(self, &mut draft);
            return draft;
        }
        self.stamp_local(draft)
    }

    /// `stampLocalSnapshot`: the user installed agy, so tern offers no installation, and the
    /// status follows the sign-in the last check read. Signing out stays with agy, since it is
    /// the user's sign-in outside tern too.
    fn stamp_local(&self, mut base: Value) -> Value {
        let setup = json!({ "canAuthenticate": true, "canInstall": false });
        base["setup"] = setup;
        base["setupMode"] = json!("existing");
        if base["enabled"] != true || base["installed"] != true {
            return base;
        }
        let auth = lock(&self.local_auth).clone();
        let error = base["status"] == "error";
        if auth.authenticated {
            if !error && let Some(object) = base.as_object_mut() {
                object.shift_remove("message");
            }
            base["status"] = json!(if error { "error" } else { "ready" });
            let mut stamped = json!({
                "status": "authenticated", "type": "oauth-personal",
                "label": auth.label.as_deref().unwrap_or("Google account"),
                "canLogout": false,
            });
            if let Some(email) = &auth.email {
                stamped["email"] = json!(email);
            }
            base["auth"] = stamped;
            return base;
        }
        if !(error && base["message"].is_string()) {
            base["message"] = json!(status::SIGN_IN_MESSAGE);
        }
        base["status"] = json!(if error { "error" } else { "warning" });
        base["auth"] = json!({ "status": "unauthenticated", "type": "oauth-personal", "label": "Google account" });
        base
    }

    /// Publishes the draft as the snapshot, keeping the usage limits it still may show.
    pub(crate) fn publish(&self) {
        let Some(snapshot) = self.snapshot() else {
            return;
        };
        let next = self.stamp(self.status.draft());
        let keep = limits::keeps(self, &next);
        snapshot.modify(|current| {
            let mut next = next;
            if keep && let Some(limits) = current.get("usageLimits") {
                next["usageLimits"] = limits.clone();
            }
            let changed = *current != next;
            *current = next;
            changed
        });
    }

    /// `isAntigravityTextGenerationAvailable`: no global hook or MCP server could run before a
    /// helper denies a tool request.
    pub(crate) fn text_generation(&self) -> bool {
        text_generation_available(self.profile_directory())
    }

    /// `onSessionStarted`, from a session or a catalog probe.
    fn session_started(
        &self,
        initialize: &Value,
        setup: &Value,
        cwd: Option<&str>,
        resumed: bool,
        google_account: Option<&identity::Account>,
    ) {
        let before = self.status.revision();
        let text_generation = self.text_generation();
        let observed = identity::session(self, setup, google_account);
        let changed = {
            let mut identity = lock(&self.google_identity);
            let changed = self.status.session_started(
                initialize,
                setup,
                cwd,
                resumed,
                text_generation,
                before,
            );
            if changed.is_some() {
                *identity = observed;
            }
            changed
        };
        if let Some((previous, next)) = changed {
            if self.managed() && previous != next {
                self.settings.remember_modes(&next);
            }
            self.publish();
        }
    }

    pub(crate) fn config_options_updated(&self, config: &[Value], from_catalog_probe: bool) {
        if self
            .status
            .config_options_updated(config, from_catalog_probe)
        {
            self.publish();
        }
    }

    pub(crate) fn available_commands(&self, commands: &[Value], cwd: Option<&str>) {
        if self.status.available_commands(commands, cwd) {
            self.publish();
        }
    }

    /// `onSignedOut` and `onAuthRequired`: nothing of the account stays.
    pub(crate) fn clear_account(&self) {
        let changed = {
            let mut identity = lock(&self.google_identity);
            *identity = None;
            self.status.clear_account()
        };
        if let Some((previous, next)) = changed {
            if self.managed() && previous != next {
                self.settings.remember_modes(&next);
            }
            self.publish();
        }
    }

    /// agy refused the existing mode's sign-in: it reads as gone until the user signs in again,
    /// here or in a terminal, which loads the models again. Without this, the next check would
    /// find the same stored sign-in and start agy on it again, and fail again, on every check.
    pub(crate) fn local_signed_out(&self) {
        let refused = std::mem::take(&mut *lock(&self.local_auth)).stored;
        if refused.is_some() {
            lock(&self.refused_sign_in).refused = refused;
        }
        lock(&self.latch).reset();
        self.clear_account();
    }

    /// The user's retry starts: the refused sign-in is tried once more, by that retry alone.
    pub(crate) fn start_retrying_refused_sign_in(&self) {
        let mut refusal = lock(&self.refused_sign_in);
        refusal.retrying = refusal.refused.take();
    }

    /// The user's retry ended. A sign-in agy refused again is refused once more by then
    /// ([`Core::local_signed_out`]); after any other end the checks read it as they find it.
    pub(crate) fn stop_retrying_refused_sign_in(&self) {
        lock(&self.refused_sign_in).retrying = None;
    }

    /// Whether the user signs in or retries a refused sign-in, which alone decides the existing
    /// mode's sign-in until it ends.
    fn sign_in_decided_by_user(&self) -> bool {
        lock(&self.refused_sign_in).retrying.is_some()
            || self.auth_flow().is_some_and(|flow| flow.is_changing())
    }

    /// `auth`, or no sign-in when it is the one agy refused, or the one the user's retry is
    /// trying and `retry` is not that retry.
    fn unless_refused(&self, auth: LocalAuth, retry: bool) -> LocalAuth {
        let hidden = {
            let refusal = lock(&self.refused_sign_in);
            auth.stored.is_some()
                && (refusal.refused == auth.stored || (!retry && refusal.retrying == auth.stored))
        };
        if hidden { LocalAuth::default() } else { auth }
    }

    /// `resolveProviderProbeTimeoutMs`: a variable may only lengthen the probe's time.
    fn probe_timeout(&self) -> Duration {
        self.settings
            .environment
            .get(PROBE_TIMEOUT_VARIABLE)
            .and_then(|value| value.trim().parse::<u64>().ok())
            .filter(|millis| *millis > 90_000 && *millis <= 2_147_483_647)
            .map_or(HEALTH_CHECK_TIMEOUT, Duration::from_millis)
    }

    /// The managed probe: files only, never a session.
    async fn managed_probe(&self) -> Probe {
        self.host.manifest.refresh_in_background();
        if let Some(issue) = self.settings.auth.issue() {
            return Probe::Setup {
                operation: "configure".into(),
                detail: issue.into(),
            };
        }
        let installation = &self.shared.installation;
        let executable = match installation
            .resolve(&self.settings.binary_path, &self.settings.environment)
            .await
        {
            Ok(executable) => executable,
            Err(error) => {
                return Probe::Setup {
                    operation: "resolve".into(),
                    detail: error.detail,
                };
            }
        };
        let (version, invalidated) =
            lock(&self.rejections).for_check(&executable.path, executable.version.as_deref());
        if let Some(version) = &version
            && let Some(detail) = self.refusal(&executable, Some(version))
        {
            return Probe::Incompatible {
                version: version.clone(),
                detail,
            };
        }
        Probe::Ready {
            version,
            invalidated_version: invalidated,
        }
    }

    /// `resolveExecutable` of the existing mode.
    pub(crate) fn local_executable(&self) -> Result<PathBuf, String> {
        let custom = !self.settings.binary_path.is_empty();
        let command = if custom {
            self.settings.binary_path.as_str()
        } else {
            "agy"
        };
        programs::find(command, &self.settings.environment)
            .map(|path| std::path::absolute(&path).unwrap_or(path))
            .ok_or_else(|| {
                if custom {
                    "The custom agy executable is missing or not executable."
                } else {
                    "The agy CLI is not installed or was not found on PATH."
                }
                .to_owned()
            })
    }

    /// The version the user's agy at `executable` tells, and why this server refuses it, if so.
    async fn local_version(&self, executable: &Path) -> (Option<String>, Option<String>) {
        let version = probe::read_local_version(executable, &self.settings.environment).await;
        let refused = version.as_deref().and_then(|version| {
            let update = Update::Cli(executable);
            probe::runtime_incompatibility(&self.shared.installation, version, update)
        });
        (version, refused)
    }

    /// Reads the user's sign-in again. A sign-in the last read found counts as gone only when it
    /// stays missing for a moment, so a Keychain lookup that misses once or a token file read
    /// while agy rewrites it does not sign the user out and drop the limits shown.
    pub(crate) async fn read_local_auth(&self) -> LocalAuth {
        self.read_local_auth_as(false).await
    }

    /// [`Core::read_local_auth`], as the user's retry of a refused sign-in when `retry`, which
    /// alone reads the sign-in it tries.
    pub(crate) async fn read_local_auth_as(&self, retry: bool) -> LocalAuth {
        let read = || async {
            let auth = probe::read_local_auth(
                &self.settings.environment,
                &self.settings.gemini_home,
                self.shared.options.keychain.as_ref(),
            )
            .await;
            self.unless_refused(auth, retry)
        };
        let auth = read().await;
        if auth.authenticated || !lock(&self.local_auth).authenticated {
            return auth;
        }
        for delay in SIGN_IN_REREAD_DELAYS {
            tokio::time::sleep(delay).await;
            let again = read().await;
            if again.authenticated {
                return again;
            }
        }
        auth
    }

    /// The existing mode's probe: the user's agy, its version and its sign-in.
    async fn existing_probe(&self) -> Probe {
        self.host.manifest.refresh_in_background();
        let executable = match self.local_executable() {
            Ok(executable) => executable,
            Err(detail) => {
                return Probe::Setup {
                    operation: "resolve".into(),
                    detail,
                };
            }
        };
        let (version, refused) = self.local_version(&executable).await;
        if let (Some(version), Some(detail)) = (&version, refused) {
            return Probe::Incompatible {
                version: version.clone(),
                detail,
            };
        }
        let auth = self.read_local_auth().await;
        // While the user signs in or retries a refused sign-in, that alone decides it: a check
        // that started agy too would try the sign-in twice, and one that reset the load would
        // make it drop the models it loads.
        if !self.sign_in_decided_by_user() {
            let signed_in = auth.authenticated;
            *lock(&self.local_auth) = auth;
            if signed_in {
                catalog::trigger_initial(self);
            } else {
                lock(&self.latch).reset();
            }
        }
        Probe::Ready {
            version,
            invalidated_version: None,
        }
    }

    /// `checkProvider`.
    async fn check(&self, defer_failure: bool) -> Value {
        if !self.status.enabled() {
            return self.stamp(self.status.draft());
        }
        let before = self.status.revision();
        let timeout = self.probe_timeout();
        let probe = async {
            if self.managed() {
                self.managed_probe().await
            } else {
                self.existing_probe().await
            }
        };
        let probe = tokio::time::timeout(timeout, probe)
            .await
            .unwrap_or(Probe::TimedOut {
                seconds: timeout.as_secs(),
            });
        let configured = self.configured().await;
        let text_generation = matches!(probe, Probe::Ready { .. })
            && configured.as_ref().is_some_and(|read| read.text_generation);
        // What was not read stays listed as it was.
        if let Some(Configured { hooks, skills, .. }) = configured {
            self.status.set_hooks(hooks);
            self.status.set_skills(skills);
        }
        let draft = self
            .status
            .apply_check(before, &probe, text_generation, defer_failure);
        if !defer_failure {
            lock(&self.usage).after_check = true;
        }
        self.stamp(draft)
    }
}

/// What agy's configuration on disk says for the machine.
struct Configured {
    hooks: Vec<Value>,
    skills: Vec<Value>,
    /// [`text_generation_available`].
    text_generation: bool,
}

/// The skills agy finds for the machine in `folders`: the user's own, then the ones written in
/// tern. The first of a name is the one listed.
fn global_skills(folders: &[PathBuf]) -> Vec<Value> {
    let mut names = HashSet::new();
    let mut skills: Vec<Value> = folders
        .iter()
        .flat_map(|folder| custom_skills::read(folder, "user"))
        .filter(|skill| names.insert(skill["name"].as_str().unwrap_or_default().to_owned()))
        .collect();
    skills.sort_by(|left, right| left["name"].as_str().cmp(&right["name"].as_str()));
    skills
}

/// The hooks agy runs from the global `hooks.json` of `profile`, its `--gemini-dir`, in every
/// workspace. tern's own reach a session as a workspace's instead
/// (`tern_server_provider::custom_hooks`), so they are not among them.
fn global_hooks(profile: &Path) -> Vec<Value> {
    std::fs::read_to_string(profile.join("config").join("hooks.json"))
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .map(|file| tern_server_provider::custom_hooks::listed_antigravity(&file))
        .unwrap_or_default()
}

/// `isAntigravityTextGenerationAvailable` on `profile`.
pub(crate) fn text_generation_available(profile: &Path) -> bool {
    for (name, key) in [("hooks.json", "hooks"), ("mcp_config.json", "mcpServers")] {
        let path = profile.join("config").join(name);
        let info = match std::fs::metadata(&path) {
            Ok(info) => info,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => return false,
        };
        if !info.is_file() || info.len() > 64_000 {
            return false;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            return false;
        };
        // CLI 1.5.8 writes an empty mcp_config.json before any server exists.
        if text.trim().is_empty() {
            continue;
        }
        let empty = serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|config| {
                let entries = config.get(key).unwrap_or(&config);
                entries.as_object().map(serde_json::Map::is_empty)
            });
        if empty != Some(true) {
            return false;
        }
    }
    true
}

/// The snapshot's checks, as a driver gives them to the registry.
struct CoreCheck(Arc<Core>);

impl Check for CoreCheck {
    fn initial(&self) -> Value {
        self.0.stamp(self.0.status.draft())
    }

    fn check(&self, defer_failure: bool) -> BoxFuture<'static, Value> {
        let core = self.0.clone();
        Box::pin(async move { core.check(defer_failure).await })
    }

    fn keeps_usage_after_check(&self, checked: &Value) -> bool {
        limits::keeps(&self.0, checked)
    }

    fn checks_usage(&self) -> bool {
        limits::reads_usage(&self.0)
    }

    fn check_usage(&self) -> BoxFuture<'static, UsageProbe> {
        let core = self.0.clone();
        Box::pin(async move { limits::read(&core).await })
    }
}

/// The live Antigravity instance `instance` is, when it is one.
pub fn antigravity_instance(instance: &Arc<dyn Instance>) -> Option<&AntigravityInstance> {
    instance.as_any().downcast_ref::<AntigravityInstance>()
}

/// A live Antigravity instance.
pub struct AntigravityInstance {
    core: Arc<Core>,
    snapshot: Arc<ManagedSnapshot>,
    auth: Arc<AuthFlow>,
}

impl AntigravityInstance {
    /// The profile agy keeps this instance's sessions in (`profileDirectory`), for text
    /// generation.
    pub fn profile_directory(&self) -> PathBuf {
        self.core.profile_directory().to_path_buf()
    }

    /// The model catalog's default chat model.
    pub fn default_model(&self) -> Option<String> {
        self.core.default_model()
    }

    /// Whether the instance runs tern's managed agy rather than the user's own.
    pub fn managed(&self) -> bool {
        self.core.managed()
    }
}

impl Instance for AntigravityInstance {
    fn snapshot(&self) -> &Arc<ManagedSnapshot> {
        &self.snapshot
    }

    fn refresh_models(&self) -> Option<BoxFuture<'static, Result<(), String>>> {
        let core = self.core.clone();
        Some(Box::pin(
            async move { catalog::refresh_models(&core).await },
        ))
    }

    fn auth(&self) -> Option<Arc<AuthFlow>> {
        Some(self.auth.clone())
    }

    fn skill_folders(&self) -> Vec<PathBuf> {
        self.core.skill_folders()
    }

    fn close(&self) {
        self.auth.close();
        for task in lock(&self.core.tasks).drain(..) {
            task.abort();
        }
        let mut cores = lock(&self.core.shared.cores);
        if cores
            .get(&self.core.id)
            .is_some_and(|core| Weak::ptr_eq(core, &self.core.me))
        {
            cores.remove(&self.core.id);
        }
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

#[cfg(test)]
mod tests;
