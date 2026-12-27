//! Route Codex sessions to an app-server shared by the provider instance.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Weak};
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Map, Value, json};
use tern_server_bridge::codec::RpcError;
use tern_server_paths::programs;
use tern_server_provider::adapter::{Answer, Opened, SessionRuntime};
use tern_server_provider::instance_environment::HostEnvironment;
use tern_server_provider::{AdapterError, EventSink, ProviderAdapter};
use tokio::process::Command;
use tokio::sync::{Mutex, broadcast};

use crate::methods::{Capabilities, ClientInfo, Initialize};
use crate::provider::{managed::Binding, shadow};
use crate::{Error, Event, Session};

mod capabilities;
mod history;
mod mcp_sign_in;
mod prompt;
mod requests;
mod runtime;
#[cfg(test)]
mod shadow_tests;
#[cfg(test)]
mod stop_tests;
mod thread_config;

const NAME: &str = "codex";
/// How long a read of the account or its limits may take.
const ACCOUNT_READ_TIMEOUT: Duration = Duration::from_secs(5);

type Instance = Arc<dyn Fn(&str) -> Option<Value> + Send + Sync>;
type Environment = HashMap<String, String>;
pub type PrepareExisting = Arc<dyn Fn(&str) -> Answer<ExistingSpawn> + Send + Sync>;
pub type PrepareManaged = Arc<dyn Fn(&str, &str) -> Answer<ManagedSpawn> + Send + Sync>;
pub type ReleaseManaged = Arc<dyn Fn(String) + Send + Sync>;
type ResolveAttachment = Arc<dyn Fn(&Value) -> Option<String> + Send + Sync>;
type PublishAccount = Arc<dyn Fn(&str, Value) + Send + Sync>;
/// Why a Codex version does not work with this server, when it does not: the registry rates the
/// version the app-server reports at its handshake (`installation.compatibility`).
pub type Compatibility = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

pub struct CodexHost {
    pub instance: Instance,
    /// The environment an app-server's starts from.
    pub environment: HostEnvironment,
    pub version: String,
    pub prepare_existing: PrepareExisting,
    pub resolve_attachment: ResolveAttachment,
    pub prepare_managed: PrepareManaged,
    pub release_managed: ReleaseManaged,
    pub publish_account: PublishAccount,
    /// The skill folders each app-server gets beside its own (`crate::skill_roots`).
    pub skill_roots: Vec<std::path::PathBuf>,
    /// The folder of the hooks the user writes in tern
    /// (`tern_server_provider::custom_hooks::root`), whose Codex hooks each thread's config
    /// carries. `None` where there is none.
    pub hooks_root: Option<std::path::PathBuf>,
}

#[derive(Debug, Deserialize)]
pub struct ExistingSpawn {
    pub command: String,
    pub args: Vec<String>,
    pub home: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct ManagedSpawn {
    #[serde(skip)]
    pub binding: Binding,
    pub command: String,
    pub args: Vec<String>,
    pub home: String,
}

struct ManagedLease {
    id: String,
    release: ReleaseManaged,
}

impl ManagedLease {
    fn new(release: ReleaseManaged) -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self {
            id: format!("codex-{}", NEXT.fetch_add(1, Ordering::Relaxed)),
            release,
        }
    }
}

impl Drop for ManagedLease {
    fn drop(&mut self) {
        (self.release)(std::mem::take(&mut self.id));
    }
}

pub struct CodexAdapter {
    inner: Arc<Adapter>,
}

struct Adapter {
    host: CodexHost,
    sink: EventSink,
    stop_limits: runtime::StopLimits,
    processes: Mutex<HashMap<String, Weak<Process>>>,
    compatibility: std::sync::OnceLock<Compatibility>,
    shadow: std::sync::OnceLock<shadow::Source>,
}

struct Process {
    session: Arc<Session>,
    // Only the receiver subscribes to notifications, so the forwarder closing
    // the channel also closes every session that reads it.
    events: broadcast::Receiver<Arc<Event>>,
    live: Arc<std::sync::atomic::AtomicBool>,
    shadow: Option<shadow::Binding>,
    managed: bool,
    binding: Option<Binding>,
    instance: String,
    publish_account: PublishAccount,
    /// The zone Codex prints times in.
    zone: jiff::tz::TimeZone,
    usage: std::sync::Mutex<AccountLimits>,
    mcp_sign_ins: mcp_sign_in::SignIns,
    owners: std::sync::Mutex<HashMap<String, String>>,
}

#[derive(Default)]
struct AccountLimits {
    generation: u64,
    latest: Option<(Value, Value)>,
}

impl CodexAdapter {
    pub fn new(host: CodexHost, sink: EventSink) -> Arc<Self> {
        Self::with_stop_limits(host, sink, runtime::StopLimits::default())
    }

    fn with_stop_limits(
        host: CodexHost,
        sink: EventSink,
        stop_limits: runtime::StopLimits,
    ) -> Arc<Self> {
        Arc::new(Self {
            inner: Arc::new(Adapter {
                host,
                sink,
                stop_limits,
                processes: Mutex::default(),
                compatibility: std::sync::OnceLock::new(),
                shadow: Default::default(),
            }),
        })
    }

    /// Supply the server's own installation and settings, never a caller's path.
    pub fn enable_shadow(
        &self,
        base: std::path::PathBuf,
        settings: Weak<tern_server_store::settings::Settings>,
    ) {
        let _ = self.inner.shadow.set(shadow::Source {
            base,
            settings,
            #[cfg(test)]
            fixture: None,
        });
    }

    /// Refuses, at its handshake, an app-server whose version `compatibility` says does not work.
    pub fn refuse_incompatible(&self, compatibility: Compatibility) {
        let _ = self.inner.compatibility.set(compatibility);
    }

    /// A restarted bridge loses its installation leases and its token listener.
    pub async fn stop_managed(&self) {
        use std::sync::atomic::Ordering;
        let mut processes = self.inner.processes.lock().await;
        processes.retain(|_, weak| {
            let Some(process) = weak.upgrade() else {
                return false;
            };
            if process.managed {
                process.live.store(false, Ordering::Release);
                process.session.client().stop();
                return false;
            }
            true
        });
    }

    /// A managed instance's sign-in changed: its app-server, which ran on the old ChatGPT
    /// connection, stops with its sessions.
    pub async fn stop_managed_instance(&self, instance: &str) {
        use std::sync::atomic::Ordering;
        let mut processes = self.inner.processes.lock().await;
        let stopped = processes
            .get(instance)
            .and_then(Weak::upgrade)
            .filter(|process| process.managed);
        if let Some(process) = stopped {
            process.live.store(false, Ordering::Release);
            process.session.client().stop();
            processes.remove(instance);
        }
    }

    /// Read the account and quota from a native process already in use. The managed
    /// subscription broker has an external usage page and no Codex account quota.
    pub async fn refresh_active(&self, instance: &str, limits_only: bool) -> bool {
        use std::sync::atomic::Ordering;
        let process = self
            .inner
            .processes
            .lock()
            .await
            .get(instance)
            .and_then(Weak::upgrade);
        let Some(process) =
            process.filter(|process| !process.managed && process.live.load(Ordering::Acquire))
        else {
            return false;
        };
        let client = process.session.client();
        let status = async {
            if limits_only {
                return None;
            }
            let response = client
                .request("account/read", json!({"refreshToken": false}))
                .await
                .ok()?;
            crate::account::status(&response)
        };
        let Ok((status, limits_read)) = tokio::time::timeout(ACCOUNT_READ_TIMEOUT, async {
            tokio::join!(status, process.read_usage())
        })
        .await
        else {
            return false;
        };
        if let Some(auth) = status {
            (self.inner.host.publish_account)(instance, json!({"auth": auth}));
        }
        limits_read
    }
}

impl ProviderAdapter for CodexAdapter {
    fn name(&self) -> &'static str {
        NAME
    }

    fn capabilities(&self, _: &str) -> Answer {
        Box::pin(async { Ok(capabilities::provider_capabilities()) })
    }

    fn plan_selection_transition(&self, _: &str, _: Value) -> Answer {
        Box::pin(async {
            Ok(tern_server_provider::selection_transition::turn_scoped_selection_transition())
        })
    }

    fn open_session(&self, instance_id: &str, input: Value) -> Answer<Arc<dyn SessionRuntime>> {
        let inner = self.inner.clone();
        let instance = instance_id.to_owned();
        Box::pin(async move {
            inner
                .open(instance, input, capabilities::provider_capabilities())
                .await
        })
    }
}

impl Adapter {
    async fn open(
        self: &Arc<Self>,
        instance: String,
        mut input: Value,
        capabilities: Value,
    ) -> Result<Arc<dyn SessionRuntime>, AdapterError> {
        let thread_config = thread_config::ThreadConfig::from_session(&mut input)
            .with_hooks(self.host.hooks_root.clone());
        let id = required(&input, "providerSessionId")?.to_owned();
        let cwd = required(&input["runtimePolicy"], "cwd")?;
        let process = if shadow::reserved(&instance) {
            self.shadow_process(&instance).await?
        } else {
            self.process(&instance, cwd).await?
        };
        let now = format!("{:.3}", jiff::Timestamp::now());
        let opened = Opened {
            provider_session: Map::from_iter([
                ("id".into(), Value::from(id.as_str())),
                ("driver".into(), Value::from(NAME)),
                ("providerInstanceId".into(), Value::from(instance.as_str())),
                ("status".into(), Value::from("ready")),
                ("cwd".into(), Value::from(cwd)),
                ("model".into(), input["modelSelection"]["model"].clone()),
                ("capabilities".into(), capabilities),
                ("createdAt".into(), Value::from(now.as_str())),
                ("updatedAt".into(), Value::from(now)),
                ("lastError".into(), Value::Null),
            ]),
            can_resume_after_restart: true,
            background_tasks_end_with_process: true,
        };
        let runtime = runtime::Runtime::new(
            id,
            instance,
            cwd.to_owned(),
            process,
            opened,
            self.sink.clone(),
            runtime::Inputs {
                thread_config,
                resolve_attachment: self.host.resolve_attachment.clone(),
                stop_limits: self.stop_limits,
            },
        );
        Ok(runtime::with_handoff(runtime, self))
    }

    async fn process(&self, id: &str, cwd: &str) -> Result<Arc<Process>, AdapterError> {
        use std::sync::atomic::Ordering;
        let mut processes = self.processes.lock().await;
        if let Some(process) = processes.get(id).and_then(Weak::upgrade)
            && process.live.load(Ordering::Acquire)
            && process.binding.as_ref().is_none_or(Binding::accepts_turns)
        {
            return Ok(process);
        }
        processes.retain(|_, process| process.strong_count() > 0);
        let instance = (self.host.instance)(id).unwrap_or_default();
        let config = &instance["config"];
        let managed = config["setupMode"] == "managed";
        let lease = managed.then(|| ManagedLease::new(self.host.release_managed.clone()));
        let mut binding = None;
        let (binary, args, home, environment) = if let Some(lease) = &lease {
            let launch = (self.host.prepare_managed)(id, &lease.id).await?;
            binding = Some(launch.binding.clone());
            let (binary, args, home) = launch.into_command()?;
            (binary, args, home, (self.host.environment)())
        } else {
            let launch = (self.host.prepare_existing)(id).await?;
            let environment =
                tern_server_provider::instance_environment::merge_instance_environment(
                    &instance["environment"],
                    &(self.host.environment)(),
                );
            if launch.command.is_empty()
                || launch.args.first().is_none_or(|arg| arg != "app-server")
            {
                return Err(failure("Codex returned an invalid launch configuration."));
            }
            (launch.command, launch.args, launch.home, environment)
        };
        let command = spawn_command(&binary, &args, home.as_deref(), &environment, cwd, managed)?;
        let zone = crate::failure::time_zone(&environment);
        let opened = Session::open_with_guard(
            command,
            lease.map(|lease| Box::new(lease) as Box<dyn Send>),
            Initialize {
                client_info: ClientInfo {
                    name: "tern".to_owned(),
                    title: "tern".to_owned(),
                    version: self.host.version.clone(),
                },
                capabilities: Capabilities {
                    experimental_api: true,
                    opt_out_notification_methods: Vec::new(),
                },
            },
        )
        .await
        .map_err(native_error)?;
        crate::skill_roots::hand(opened.0.client(), &self.host.skill_roots).await;
        let process = self.connect(id, opened, managed, binding, zone, None)?;
        processes.insert(id.to_owned(), Arc::downgrade(&process));
        Ok(process)
    }

    async fn shadow_process(&self, id: &str) -> Result<Arc<Process>, AdapterError> {
        let source = self.shadow.get().ok_or(AdapterError::Closed)?;
        let lease = source
            .acquire(id)
            .await
            .map_err(|_| failure(shadow::FAILED))?;
        let opened = lease
            .open(&self.host.version)
            .await
            .map_err(|_| failure(shadow::FAILED))?;
        lease
            .verify(opened.0.client(), false)
            .await
            .map_err(|_| failure(shadow::FAILED))?;
        crate::skill_roots::hand(opened.0.client(), &self.host.skill_roots).await;
        self.connect(
            id,
            opened,
            false,
            None,
            jiff::tz::TimeZone::system(),
            Some(lease.binding()),
        )
    }

    fn connect(
        &self,
        id: &str,
        opened: (Session, crate::methods::Initialized, crate::Incoming),
        managed: bool,
        binding: Option<Binding>,
        zone: jiff::tz::TimeZone,
        shadow: Option<shadow::Binding>,
    ) -> Result<Arc<Process>, AdapterError> {
        use std::sync::atomic::{AtomicBool, Ordering};
        let (session, initialized, mut incoming) = opened;
        if let Some(detail) = self
            .compatibility
            .get()
            .zip(handshake_version(&initialized.user_agent))
            .and_then(|(compatibility, version)| compatibility(&version))
        {
            // Dropping the session stops the process.
            return Err(failure(&detail));
        }
        let session = Arc::new(session);
        if binding.as_ref().is_some_and(|b| !b.attach(&session)) {
            return Err(AdapterError::Closed);
        }
        let (send, events) = broadcast::channel(512);
        let live = Arc::new(AtomicBool::new(true));
        let process = Arc::new(Process {
            session: session.clone(),
            events,
            live: live.clone(),
            shadow,
            managed,
            binding,
            instance: id.to_owned(),
            publish_account: self.host.publish_account.clone(),
            zone,
            usage: Default::default(),
            mcp_sign_ins: Default::default(),
            owners: std::sync::Mutex::default(),
        });
        let weak = Arc::downgrade(&process);
        tokio::spawn(async move {
            while let Some(event) = incoming.recv().await {
                if let Event::Notification { method, params } = &event
                    && method == "account/rateLimits/updated"
                    && let Some(owner) = weak.upgrade()
                {
                    owner.update_usage(params, None);
                }
                if let Event::Notification { method, params } = &event
                    && method == "mcpServer/oauthLogin/completed"
                    && let Some(owner) = weak.upgrade()
                {
                    owner.mcp_sign_ins.completed(params);
                }
                if let Event::Request { id, params, .. } = &event {
                    let thread = params["threadId"]
                        .as_str()
                        .or_else(|| params["conversationId"].as_str());
                    let Some(owner) = weak.upgrade() else { break };
                    let registered = thread.is_some_and(|id| owner.owns_thread(id));
                    if !registered {
                        let _ = owner
                            .session
                            .client()
                            .respond(
                                id.clone(),
                                Err(requests::invalid(
                                    "No live Codex session owns this request.",
                                )),
                            )
                            .await;
                        continue;
                    }
                }
                let _ = send.send(Arc::new(event));
            }
            live.store(false, Ordering::Release);
        });
        Ok(process)
    }
}

impl Process {
    async fn check_turn(&self) -> Result<(), AdapterError> {
        if let Some(binding) = &self.shadow {
            binding
                .lease
                .upgrade()
                .ok_or(AdapterError::Closed)?
                .verify(self.session.client(), true)
                .await
                .map_err(|_| failure(shadow::FAILED))?;
        }
        Ok(())
    }

    fn account_limits(&self) -> std::sync::MutexGuard<'_, AccountLimits> {
        self.usage
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The account's merged rate limit snapshot, as Codex last reported it.
    fn rate_limits(&self) -> Option<Value> {
        let stored = self.account_limits();
        stored.latest.as_ref().map(|(snapshot, _)| snapshot.clone())
    }

    /// Asks Codex for the account's limits. Whether it told them.
    async fn read_usage(&self) -> bool {
        let checked_generation = self.account_limits().generation;
        self.session
            .client()
            .request("account/rateLimits/read", Value::Null)
            .await
            .is_ok_and(|response| self.update_usage(&response, Some(checked_generation)))
    }

    /// [`Self::read_usage`] for a turn that waits on it, so it gives up soon.
    async fn read_usage_soon(&self) {
        if !matches!(
            tokio::time::timeout(ACCOUNT_READ_TIMEOUT, self.read_usage()).await,
            Ok(true)
        ) {
            tracing::warn!("Codex did not say when its usage limit resets");
        }
    }

    /// Keeps the limits Codex reported, and shows them as the instance's. A managed instance's
    /// usage is on an external page, so its limits only tell when a turn's limit resets.
    fn update_usage(&self, response: &Value, checked_generation: Option<u64>) -> bool {
        let mut stored = self.account_limits();
        if checked_generation.is_some_and(|generation| generation != stored.generation) {
            // The reader already received a newer account notification.
            return true;
        }
        let prior = stored.latest.as_ref();
        let previous_snapshot = checked_generation
            .is_none()
            .then(|| prior.map(|(snapshot, _)| snapshot))
            .flatten();
        let Some((snapshot, mut limits)) = crate::account::usage(response, previous_snapshot)
        else {
            return false;
        };
        stored.generation += 1;
        if checked_generation.is_none()
            && let Some((_, old)) = &stored.latest
        {
            if let Some(credits) = old.get("resetCredits") {
                limits["resetCredits"] = credits.clone();
            }
            if limits["windows"] == old["windows"] {
                stored.latest = Some((snapshot, old.clone()));
                return true;
            }
        }
        stored.latest = Some((snapshot, limits.clone()));
        if !self.managed && self.shadow.is_none() {
            (self.publish_account)(&self.instance, json!({"usageLimits": limits}));
        }
        true
    }

    fn owners(&self) -> std::sync::MutexGuard<'_, HashMap<String, String>> {
        self.owners
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn owns_thread(&self, native: &str) -> bool {
        self.owners().contains_key(native)
    }

    fn claim(&self, native: String, session: &str) {
        let mut owners = self.owners();
        owners.retain(|_, id| id != session);
        owners.insert(native, session.to_owned());
    }

    fn release(&self, session: &str) {
        self.owners().retain(|_, owner| owner != session);
    }
}

impl ManagedSpawn {
    fn into_command(self) -> Result<(String, Vec<String>, Option<String>), AdapterError> {
        if !Path::new(&self.command).is_absolute()
            || !Path::new(&self.home).is_absolute()
            || self
                .args
                .first()
                .is_none_or(|command| command != "app-server")
        {
            return Err(failure(
                "Managed Codex returned an invalid launch configuration.",
            ));
        }
        Ok((self.command, self.args, Some(self.home)))
    }
}

fn spawn_command(
    binary: &str,
    args: &[String],
    home: Option<&str>,
    environment: &Environment,
    cwd: &str,
    managed: bool,
) -> Result<Command, AdapterError> {
    let mut command = Command::new(programs::executable(binary, environment));
    command
        .args(args)
        .current_dir(cwd)
        .env_clear()
        .env("CODEX_INTERNAL_ORIGINATOR_OVERRIDE", "tern")
        .envs(environment);
    if managed {
        for key in [
            "ACCESS_TOKEN",
            "TERN_CODEX_LAUNCH_ARGS",
            "OPENAI_API_KEY",
            "OPENAI_BASE_URL",
        ] {
            command.env_remove(key);
        }
    }
    if let Some(home) = home {
        if !Path::new(home).is_absolute() {
            return Err(failure(
                "The configured Codex home must resolve to an absolute path.",
            ));
        }
        command.env("CODEX_HOME", home);
    }
    Ok(command)
}

/// The version in `initialize`'s `userAgent` (`codex_cli_rs/0.166.0 (...)`).
pub(crate) fn handshake_version(user_agent: &str) -> Option<String> {
    let (_, rest) = user_agent.split_once('/')?;
    let version: String = rest.chars().take_while(|c| !c.is_whitespace()).collect();
    (!version.is_empty()).then_some(version)
}

fn required<'a>(input: &'a Value, key: &str) -> Result<&'a str, AdapterError> {
    input[key]
        .as_str()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| failure(&format!("Missing Codex request field {key}.")))
}

fn failure(message: &str) -> AdapterError {
    AdapterError::Failed(RpcError::new(RpcError::FAILED, message))
}

fn unsupported(message: &str) -> AdapterError {
    AdapterError::Failed(RpcError::new(RpcError::UNSUPPORTED, message))
}

fn native_error(error: Error) -> AdapterError {
    // The app-server can echo local configuration, URLs and credentials in its error data.
    match error {
        Error::Closed => AdapterError::Closed,
        Error::Timeout(_) => AdapterError::Failed(RpcError {
            code: RpcError::FAILED,
            message: error.to_string(),
            data: Some(json!({ "outcomeUnknown": true })),
        }),
        _ => failure(&error.to_string()),
    }
}

/// A writer conflict must leave the existing native thread available for retry.
fn resume_error(error: Error, source: &Value) -> AdapterError {
    if let Error::Rpc(reply) = &error
        && reply.code == -32600
        && reply.message.contains("already has an active writer")
    {
        let detail = "This conversation is open in another Codex client, such as the Codex app, the Codex CLI, or an IDE extension. Codex lets one client write to a conversation at a time. Quit that client, then send your message again.";
        return tern_server_provider::adapter_error::Tagged::new(
            tern_server_provider::error::THREAD_IN_USE,
            detail.to_owned(),
            json!({ "driver": NAME, "providerThreadId": source["id"], "detail": detail }),
            None,
        )
        .into_adapter_error();
    }
    native_error(error)
}

#[cfg(test)]
mod tests {
    use tern_server_paths::testing::local;

    use super::*;

    #[test]
    fn the_handshake_names_codexs_version() {
        assert_eq!(
            handshake_version("codex_cli_rs/0.140.0 (Mac OS 15.0; arm64)").as_deref(),
            Some("0.140.0")
        );
        assert_eq!(handshake_version("codex"), None);
    }

    #[test]
    fn resume_errors_preserve_recovery_guards_without_echoing_native_data() {
        let timeout = resume_error(Error::Timeout("thread/resume".into()), &Value::Null);
        assert_eq!(timeout.data(), Some(&json!({ "outcomeUnknown": true })));

        let conflict = resume_error(
            Error::Rpc(RpcError::new(
                -32600,
                "thread fixture already has an active writer",
            )),
            &json!({ "id": "provider-thread" }),
        );
        assert_eq!(
            conflict.tag(),
            Some(tern_server_provider::error::THREAD_IN_USE)
        );
        let data = conflict.data().expect("tagged thread-in-use error");
        assert_eq!(data["providerThreadId"], "provider-thread");
        assert!(!data.to_string().contains("fixture"));
    }

    #[test]
    fn managed_runtime_replaces_home_and_rejects_ambient_auth_overrides() {
        let codex = local("/scratch/bin/codex");
        let managed = local("/scratch/managed");
        let prepared = ManagedSpawn {
            command: codex.clone(),
            args: vec!["app-server".into(), "-c".into(), "fixture=true".into()],
            home: managed.clone(),
            binding: Default::default(),
        };
        let (binary, args, home) = prepared.into_command().unwrap();
        let env = [
            ("HOME".into(), "/scratch".into()),
            ("CODEX_HOME".into(), "/scratch/other-codex".into()),
            ("OPENAI_API_KEY".into(), "fixture-key".into()),
            ("OPENAI_BASE_URL".into(), "https://example.test".into()),
            ("ACCESS_TOKEN".into(), "fixture-token".into()),
            ("TERN_CODEX_LAUNCH_ARGS".into(), "fixture-args".into()),
        ]
        .into();
        let cmd = spawn_command(
            &binary,
            &args,
            home.as_deref(),
            &env,
            "/scratch/project",
            true,
        )
        .unwrap();
        let cmd = cmd.as_std();
        assert_eq!(cmd.get_program(), &*codex);
        assert_eq!(
            cmd.get_args().collect::<Vec<_>>(),
            ["app-server", "-c", "fixture=true"]
        );
        assert!(
            cmd.get_envs()
                .any(|(key, value)| key == "CODEX_HOME"
                    && value.is_some_and(|home| home == &*managed))
        );
        for key in [
            "OPENAI_API_KEY",
            "OPENAI_BASE_URL",
            "ACCESS_TOKEN",
            "TERN_CODEX_LAUNCH_ARGS",
        ] {
            assert!(
                !cmd.get_envs()
                    .any(|(candidate, value)| candidate == key && value.is_some())
            );
        }
        assert!(
            ManagedSpawn {
                command: "relative/codex".into(),
                args: vec!["app-server".into()],
                home: managed.clone(),
                binding: Default::default(),
            }
            .into_command()
            .is_err()
        );
    }
}
