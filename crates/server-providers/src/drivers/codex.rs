//! The Codex driver (`Drivers/CodexDriver.ts` and `CodexManagedProvider.ts`): an instance on
//! the user's own Codex (existing), or on one tern installs and signs in to with ChatGPT
//! (managed, `setupMode: "managed"`). What Codex itself is asked and how the rows read is in
//! `tern_server_codex::provider`; this module puts it on the registry's traits.
//!
//! Beside the registry's own calls, an instance serves what Codex sessions and text generation
//! ask of it, through [`CodexInstance`]: an existing launch, a managed launch and its release,
//! the usage a session reads, a folder's skills, and a text generation's launch.

mod auth;
pub mod catalog;
mod existing;
mod hooks;
mod install;
mod managed;
mod reset;
mod shadow;
mod text;

pub use hooks::{AdapterHooks, adapter_hooks};

use std::any::Any;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, Weak};

use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tern_server_codex::provider::chatgpt::Failure;
use tern_server_codex::provider::helper::Helper;
use tern_server_codex::provider::install::Installs;
use tern_server_codex::provider::launch::{self, Existing as Resolved};
use tern_server_codex::provider::managed::{Access, EnvironmentId, ManagedRuntime};
use tern_server_codex::provider::oauth::{ChatGptAuth, Endpoints};
use tern_server_codex::provider::probe::Waits;
use tern_server_codex::provider::settings::{HomeLayout, Settings};
use tern_server_codex::provider::status::Identity;
use tern_server_codex::{ExistingSpawn, ManagedSpawn, managed_token};
use tern_server_paths::programs;
use tern_server_provider::custom_skills;
use tern_server_provider::instance_environment::merge_instance_environment;

use crate::auth::AuthFlow;
use crate::driver::{CreateInput, Driver, Host, Instance, Metadata};
use crate::snapshot::ManagedSnapshot;
use crate::usage_limits::Report;

const KIND: &str = "codex";

/// What the Codex driver needs of the server besides the registry's host.
pub struct Services {
    /// The server's working directory, where checks run.
    pub cwd: PathBuf,
    /// tern-server, which managed Codex runs as its token command.
    pub program: PathBuf,
    /// This server's environment id, which the token broker's requests carry.
    pub environment_id: EnvironmentId,
    /// Where an account's ChatGPT catalog is read (`chatgpt::MODELS_URL`).
    pub models_url: String,
    /// Where ChatGPT sign-in is asked: OpenAI's, unless a test points it at a fake issuer.
    pub oauth: Endpoints,
    /// How long a check waits where it can go on without an answer.
    pub waits: Waits,
}

/// Stops the managed app-servers of an instance (`CodexAdapter::stop_managed_instance`).
pub type StopProcesses = Arc<dyn Fn(String) -> BoxFuture<'static, ()> + Send + Sync>;

/// What every Codex instance shares: the installs, the token broker and the managed instances
/// the broker hands tokens for.
pub(crate) struct Shared {
    services: Services,
    me: Weak<Shared>,
    initialized: OnceLock<Arc<Initialized>>,
    managed: Mutex<HashMap<String, Weak<managed::Managed>>>,
    /// The instance each session lease's launch belongs to.
    lease_owners: Mutex<HashMap<String, String>>,
    /// What a sign-in change stops, once the server gave it.
    stop_processes: OnceLock<StopProcesses>,
}

/// Services built together from the first registry host.
struct Initialized {
    host: Arc<Host>,
    installs: Arc<Installs>,
    runtime: ManagedRuntime,
}

impl Shared {
    fn init(&self, host: &Arc<Host>) -> &Arc<Initialized> {
        self.initialized.get_or_init(|| {
            let manifest = host.manifest.clone();
            let supported = Arc::new(move |version: &str| {
                manifest
                    .compatibility(KIND, Some(version))
                    .is_some_and(|rating| rating["status"] == "supported")
            });
            let installs = Arc::new(Installs::new(
                &host.base_dir,
                &(host.environment)(),
                supported,
                self.services.waits.local,
            ));
            let environment = (host.environment)();
            let home_dir = PathBuf::from(programs::home(&environment).unwrap_or_default());
            let shared = self.me.clone();
            let access: Access = Arc::new(move |instance, grant| {
                let shared = shared.clone();
                Box::pin(async move {
                    let managed = shared
                        .upgrade()
                        .and_then(|shared| shared.managed_instance(&instance))
                        .ok_or(managed_token::Error)?;
                    let token = managed
                        .token(grant)
                        .await
                        .map_err(|_| managed_token::Error)?;
                    managed_token::Token::new(token)
                })
            });
            let runtime = ManagedRuntime::new(
                std::path::absolute(&host.state_dir).unwrap_or_else(|_| host.state_dir.clone()),
                home_dir,
                self.services.cwd.clone(),
                self.services.program.clone(),
                self.services.environment_id.clone(),
                access,
            );
            Arc::new(Initialized {
                host: host.clone(),
                installs,
                runtime,
            })
        })
    }

    fn own_lease(&self, lease: &str, instance_id: &str) {
        self.lease_owners
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(lease.to_owned(), instance_id.to_owned());
    }

    fn disown_lease(&self, lease: &str) -> Option<String> {
        self.lease_owners
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(lease)
    }

    /// Ends the grant of a session's process, whichever managed instance launched it.
    fn release_lease(&self, lease: &str) {
        if let Some(managed) = self
            .disown_lease(lease)
            .and_then(|owner| self.managed_instance(&owner))
        {
            managed.release(lease);
        }
    }

    fn managed_instance(&self, id: &str) -> Option<Arc<managed::Managed>> {
        self.managed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(id)
            .and_then(Weak::upgrade)
    }
}

pub struct CodexDriver {
    shared: Arc<Shared>,
}

impl CodexDriver {
    pub fn new(services: Services) -> Arc<Self> {
        Arc::new(Self {
            shared: Arc::new_cyclic(|me| Shared {
                services,
                me: me.clone(),
                initialized: OnceLock::new(),
                managed: Mutex::default(),
                lease_owners: Mutex::default(),
                stop_processes: OnceLock::new(),
            }),
        })
    }

    /// The installs managed instances run, once an instance was built.
    pub fn installs(&self) -> Option<Arc<Installs>> {
        self.shared
            .initialized
            .get()
            .map(|initialized| initialized.installs.clone())
    }

    /// Gives what stops a managed instance's app-servers when its sign-in changes, so no
    /// process keeps running on the old ChatGPT connection.
    pub fn stop_managed_processes_with(&self, stop: StopProcesses) {
        let _ = self.shared.stop_processes.set(stop);
    }
}

/// A live Codex instance.
pub struct CodexInstance {
    snapshot: Arc<ManagedSnapshot>,
    kind: Kind,
    /// Follows `codex login` and `codex logout` while the instance lives.
    _login_watcher: Option<notify::RecommendedWatcher>,
}

enum Kind {
    Shadow,
    Existing(Arc<existing::Existing>),
    Managed(Arc<managed::Managed>),
}

/// The Codex instance behind a registry instance, if it is one.
pub fn codex_instance(instance: &Arc<dyn Instance>) -> Option<&CodexInstance> {
    instance.as_any().downcast_ref::<CodexInstance>()
}

/// What a text generation runs: the prepared request, and what its process holds while it runs
/// (a managed run's token grant).
pub struct TextLaunch {
    pub prepared: Value,
    pub guard: Option<Box<dyn Send>>,
}

impl CodexInstance {
    pub fn is_managed(&self) -> bool {
        matches!(self.kind, Kind::Managed(_))
    }

    pub(crate) async fn select_method(&self, method: &str) -> Result<(), Failure> {
        let client = tern_server_codex::provider::oauth::selected_client(method)?;
        self.select_account(client).await
    }

    /// Select a saved registration without signing out other accounts.
    /// This is separate from starting an interactive OAuth flow, which
    /// intentionally stops sessions and invalidates all of their grants.
    pub async fn select_account(&self, client: &str) -> Result<(), Failure> {
        let Kind::Managed(managed) = &self.kind else {
            return Err(Failure::new("select", "Choose a managed Codex instance."));
        };
        managed.select(client, self.snapshot.clone()).await
    }

    /// `codex.prepareExistingLaunch`: an existing instance's app-server command.
    pub fn prepare_existing(&self) -> BoxFuture<'static, Result<ExistingSpawn, String>> {
        match &self.kind {
            Kind::Existing(existing) => existing.launch(),
            Kind::Shadow => {
                Box::pin(async { Err("This account requires a verified session.".into()) })
            }
            Kind::Managed(_) => Box::pin(async { Err("This Codex instance is managed.".into()) }),
        }
    }

    /// `codex.prepareManagedLaunch`: a managed session's app-server under `lease`, with a token
    /// grant until [`CodexInstance::release_managed`]. The error says what to do.
    pub fn prepare_managed(&self, lease: &str) -> BoxFuture<'static, Result<ManagedSpawn, String>> {
        match &self.kind {
            Kind::Managed(managed) => managed.launch(lease.to_owned()),
            Kind::Existing(_) | Kind::Shadow => {
                Box::pin(async { Err("This Codex instance is not managed.".into()) })
            }
        }
    }

    /// `codex.releaseManagedRuntime`: the process under `lease`, of this instance or another
    /// managed one, stopped.
    pub fn release_managed(&self, lease: &str) {
        if let Kind::Managed(managed) = &self.kind {
            managed.shared.release_lease(lease);
        }
    }

    /// The usage and sign-in a session read on its own app-server (`apply_codex_patch` in
    /// `tern-server`): `{usageLimits?, auth?}`. A managed row's usage is ChatGPT's and stays.
    pub fn account_patch(&self, patch: &Value) {
        self.snapshot.modify(|row| apply_account_patch(row, patch));
    }

    /// The windows a session's usage notification changed (`onUsageLimits`), merged window by
    /// window as upstream does.
    pub fn usage_update(&self, windows: Vec<Value>, checked_at: String) {
        self.snapshot.apply_usage_limits(&Report {
            windows,
            checked_at,
            auth_label: None,
            complete: false,
        });
    }

    /// `provider.consumeResetCredit`: redeems a banked usage reset and checks the row until it
    /// shows the new limits; `{outcome}`, or what went wrong. Managed rows bank none.
    pub fn consume_reset_credit(&self) -> BoxFuture<'static, Result<Value, String>> {
        match &self.kind {
            Kind::Existing(existing) => existing.consume_reset_credit(self.snapshot.clone()),
            Kind::Managed(_) | Kind::Shadow => {
                Box::pin(async { Err("This provider does not bank reset credits.".to_owned()) })
            }
        }
    }

    /// `snapshotForCwd`: the row with `cwd`'s skills.
    pub fn snapshot_for_cwd(&self, cwd: &str) -> BoxFuture<'static, Result<Value, String>> {
        let row = self.snapshot.get();
        match &self.kind {
            Kind::Shadow => Box::pin(async move { Ok(row) }),
            Kind::Existing(existing) => existing.skills(row, cwd.to_owned()),
            Kind::Managed(managed) => managed.skills(row, cwd.to_owned()),
        }
    }

    /// The launch of a text generation for `selection`
    /// (`{instanceId, model, options?}`), with the model the row lists for it.
    pub fn text_generation(
        &self,
        selection: &Value,
    ) -> BoxFuture<'static, Result<TextLaunch, String>> {
        let models = self.snapshot.get()["models"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let selection = selection.clone();
        match &self.kind {
            Kind::Shadow => {
                Box::pin(async { Err("This account requires a verified session.".into()) })
            }
            Kind::Existing(existing) => {
                let resolved = &existing.resolved;
                let launch_args = resolved.resolved_launch_args();
                let (mcp_list_args, exec_args) = text::existing_args(&launch_args);
                let env = launch::process_environment(
                    &resolved.environment,
                    resolved.home_path.as_deref(),
                );
                let prepared = text::prepared(
                    &selection,
                    &models,
                    &resolved.settings.custom_models,
                    text::Parts {
                        binary: &resolved.binary_path,
                        env,
                        mcp_list_args,
                        exec_args,
                        managed: false,
                    },
                );
                Box::pin(async move {
                    Ok(TextLaunch {
                        prepared,
                        guard: None,
                    })
                })
            }
            Kind::Managed(managed) => {
                let managed = managed.clone();
                Box::pin(async move {
                    let runtime = managed
                        .text_runtime()
                        .await
                        .map_err(|failure: Failure| failure.detail)?;
                    let args = text::managed_exec_args(&runtime.args);
                    let home = runtime.home.display().to_string();
                    let env = launch::process_environment(&runtime.environment, Some(&home));
                    let prepared = text::prepared(
                        &selection,
                        &models,
                        &managed.settings.custom_models,
                        text::Parts {
                            binary: &runtime.command,
                            env,
                            mcp_list_args: args.clone(),
                            exec_args: args,
                            managed: true,
                        },
                    );
                    Ok(TextLaunch {
                        prepared,
                        guard: Some(Box::new(runtime.grant)),
                    })
                })
            }
        }
    }
}

/// `apply_codex_patch`: a session's live reading of its row's usage and sign-in. Reset credits
/// a notification leaves out stay; the sign-in keeps what a check found when it is the same
/// login.
fn apply_account_patch(row: &mut Value, patch: &Value) -> bool {
    if row["auth"]["subscriptionSharing"] == true {
        return false;
    }
    let mut changed = false;
    let same_login = patch.get("auth").is_none_or(|auth| {
        ["status", "type", "email"]
            .iter()
            .all(|key| row["auth"][key] == auth[key])
    });
    if !same_login && let Some(row) = row.as_object_mut() {
        changed = row.shift_remove("usageLimits").is_some();
    }
    if let Some(limits) = patch
        .get("usageLimits")
        .filter(|limits| *limits != &row["usageLimits"])
    {
        let mut next = limits.clone();
        if next.get("resetCredits").is_none()
            && let Some(credits) = row["usageLimits"].get("resetCredits")
        {
            next["resetCredits"] = credits.clone();
        }
        row["usageLimits"] = next;
        changed = true;
    }
    if let Some(auth) = patch.get("auth") {
        let mut next = auth.clone();
        if same_login {
            for key in [
                "label",
                "canLogout",
                "action",
                "profileId",
                "workspaceId",
                "endpoint",
            ] {
                if let Some(value) = row["auth"].get(key) {
                    next[key] = value.clone();
                }
            }
        }
        if row["auth"] != next {
            row["auth"] = next;
            changed = true;
        }
    }
    changed
}

impl Instance for CodexInstance {
    fn snapshot(&self) -> &Arc<ManagedSnapshot> {
        &self.snapshot
    }

    fn auth(&self) -> Option<Arc<AuthFlow>> {
        match &self.kind {
            Kind::Managed(managed) => Some(managed.flow.clone()),
            Kind::Existing(_) | Kind::Shadow => None,
        }
    }

    fn invalidate_caches(&self) -> BoxFuture<'static, ()> {
        match &self.kind {
            Kind::Existing(existing) => {
                let existing = existing.clone();
                Box::pin(async move { existing.helper.invalidate_all().await })
            }
            Kind::Managed(_) | Kind::Shadow => Box::pin(async {}),
        }
    }

    /// The shared home's, which a shadow home links, then the user's `~/.agents/skills`. Codex
    /// reads both (`roots_from_layer_stack` in its `host_roots.rs`), but only the first is its
    /// alone: other agents read the second too, so a new skill does not go there.
    fn skill_folders(&self) -> Vec<PathBuf> {
        let (layout, environment) = match &self.kind {
            Kind::Existing(existing) => (&existing.resolved.layout, &existing.resolved.environment),
            Kind::Managed(managed) => (&managed.layout, &managed.environment),
            Kind::Shadow => return Vec::new(),
        };
        let mut folders = vec![layout.shared.join("skills")];
        if let Some(home) = programs::home(environment) {
            folders.push(Path::new(home).join(".agents").join("skills"));
        }
        folders
    }

    fn close(&self) {
        match &self.kind {
            Kind::Existing(existing) => {
                let existing = existing.clone();
                tokio::spawn(async move { existing.helper.invalidate_all().await });
            }
            Kind::Managed(managed) => {
                managed.flow.close();
                managed.revoke();
            }
            Kind::Shadow => (),
        }
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

impl Driver for CodexDriver {
    fn kind(&self) -> &'static str {
        KIND
    }

    fn metadata(&self) -> Metadata {
        Metadata {
            display_name: "Codex",
            snapshot_omits_display_name: false,
            has_default_instance: true,
            enabled_by_default: true,
            receives_custom_skills: true,
        }
    }

    fn check_config(&self, config: &Value) -> Result<(), String> {
        if config == &json!({"setupMode":"shadow"}) {
            return Ok(());
        }
        Settings::decode(config).map(|_| ())
    }

    fn create(&self, input: CreateInput) -> BoxFuture<'static, Result<Arc<dyn Instance>, String>> {
        let shared = self.shared.clone();
        Box::pin(async move {
            if input.config["setupMode"] == "shadow" {
                return shadow::create(input);
            }
            let initialized = shared.init(&input.host);
            let settings = Settings::decode(&input.config)?;
            let host = input.host.clone();
            let cwd = shared.services.cwd.clone();
            let host_environment = (host.environment)();
            let identity = |layout: &HomeLayout| Identity {
                instance_id: input.instance_id.clone(),
                display_name: input.display_name.clone(),
                accent_color: input.accent_color.clone(),
                continuation_key: layout.continuation_key.clone(),
            };
            if settings.managed {
                let environment = merge_instance_environment(&input.environment, &host_environment);
                let home_dir = PathBuf::from(programs::home(&environment).unwrap_or_default());
                let layout = HomeLayout::managed(
                    &host.state_dir,
                    &input.instance_id,
                    &settings,
                    &home_dir,
                    &cwd,
                );
                let oauth = ChatGptAuth::new(
                    tern_server_store::secrets::dir(&host.state_dir),
                    &input.instance_id,
                    shared.services.oauth.clone(),
                    shared.services.environment_id.clone(),
                );
                let flow = AuthFlow::new(
                    &input.instance_id,
                    auth::binding(&input.instance_id),
                    Arc::new(auth::ChatGptAuthenticator {
                        instance_id: input.instance_id.clone(),
                        oauth: oauth.clone(),
                    }),
                );
                let managed = Arc::new(managed::Managed {
                    id: input.instance_id.clone(),
                    identity: identity(&layout),
                    enabled: input.enabled,
                    settings,
                    environment,
                    layout,
                    oauth,
                    flow: flow.clone(),
                    shared: shared.clone(),
                    initialized: initialized.clone(),
                    selection: Default::default(),
                    leases: Default::default(),
                });
                shared
                    .managed
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .insert(input.instance_id.clone(), Arc::downgrade(&managed));
                let snapshot = ManagedSnapshot::new(
                    &input.instance_id,
                    Arc::new(ManagedCheck(managed.clone())),
                    host,
                );
                refresh_on_sign_in(&flow, &snapshot);
                return Ok(Arc::new(CodexInstance {
                    snapshot,
                    kind: Kind::Managed(managed),
                    _login_watcher: None,
                }) as Arc<dyn Instance>);
            }
            let entry = json!({ "config": input.config, "environment": input.environment });
            let resolved = Resolved::resolve(&entry, &host_environment, &cwd)?;
            tern_server_codex::provider::home::materialize(&resolved.layout).await?;
            let existing = Arc::new(existing::Existing {
                identity: identity(&resolved.layout),
                enabled: input.enabled,
                resolved,
                helper: Helper::new(
                    cwd.clone(),
                    host.server_version.clone(),
                    custom_skills::extra_roots(&host.state_dir),
                    shared.services.waits.config,
                ),
                host: host.clone(),
                cwd,
            });
            let snapshot = ManagedSnapshot::new(
                &input.instance_id,
                Arc::new(existing::ExistingCheck(existing.clone())),
                host,
            );
            let login_watcher = existing.watch_login(&snapshot);
            Ok(Arc::new(CodexInstance {
                snapshot,
                kind: Kind::Existing(existing),
                _login_watcher: login_watcher,
            }) as Arc<dyn Instance>)
        })
    }
}

/// `CodexManagedProvider`'s subscription: the row is checked again each time a sign-in, a
/// sign-out or a removal ends, once the flow admits work again.
fn refresh_on_sign_in(flow: &Arc<AuthFlow>, snapshot: &Arc<ManagedSnapshot>) {
    use futures_util::StreamExt;
    let mut states = flow.subscribe("managed-codex-snapshot");
    let (flow, snapshot) = (Arc::downgrade(flow), Arc::downgrade(snapshot));
    // A state that only lists the methods again changed nothing the row shows.
    let shown = |mut state: Value| {
        if let Some(state) = state.as_object_mut() {
            state.remove("methods");
        }
        state
    };
    tokio::spawn(async move {
        // The first state is the current one, which the snapshot's own first check covers.
        let Some(first) = states.next().await else {
            return;
        };
        let mut last = shown(first);
        while let Some(state) = states.next().await {
            let state = shown(state);
            let ended = matches!(
                state["phase"].as_str(),
                Some("idle" | "succeeded" | "failed" | "cancelled")
            );
            if !ended || state == last {
                last = state;
                continue;
            }
            last = state;
            for _ in 0..100 {
                match flow.upgrade() {
                    Some(flow) if flow.is_changing() => {
                        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                    }
                    _ => break,
                }
            }
            let Some(snapshot) = snapshot.upgrade() else {
                return;
            };
            snapshot.refresh().await;
        }
    });
}

/// The checks of a managed instance: no usage of its own, and no catalog of the manifest's.
struct ManagedCheck(Arc<managed::Managed>);

impl crate::snapshot::Check for ManagedCheck {
    fn initial(&self) -> Value {
        self.0
            .pending(&tern_server_wire::time::format_iso(jiff::Timestamp::now()))
    }

    fn check(&self, _defer_failure: bool) -> BoxFuture<'static, Value> {
        Box::pin(self.0.clone().run_check())
    }
}

#[cfg(test)]
mod tests;
