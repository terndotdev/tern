//! Route opt-in Codex sessions to an app-server shared by the provider instance.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Weak};
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};
use tern_server_bridge::codec::RpcError;
use tern_server_provider::adapter::{Answer, Opened, SessionRuntime};
use tern_server_provider::{AdapterError, EventSink, ProviderAdapter};
use tokio::process::Command;
use tokio::sync::{Mutex, broadcast};

use crate::methods::{Capabilities, ClientInfo, Initialize};
use crate::{Error, Event, Session};

mod capabilities;
mod history;
mod mcp_sign_in;
mod requests;
mod runtime;
mod thread_config;

const NAME: &str = "codex";

type Instance = Arc<dyn Fn(&str) -> Option<Value> + Send + Sync>;
type Environment = HashMap<String, String>;
pub type PrepareManaged = Arc<dyn Fn(&str, &str) -> Answer<ManagedSpawn> + Send + Sync>;
pub type ReleaseManaged = Arc<dyn Fn(String) + Send + Sync>;
type PublishAccount = Arc<dyn Fn(&str, Value) + Send + Sync>;

pub struct CodexHost {
    pub instance: Instance,
    pub environment: Environment,
    pub version: String,
    pub prepare_managed: PrepareManaged,
    pub release_managed: ReleaseManaged,
    pub publish_account: PublishAccount,
}

#[derive(Deserialize)]
pub struct ManagedSpawn {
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
    processes: Mutex<HashMap<String, Weak<Process>>>,
}

struct Process {
    session: Arc<Session>,
    // Only the receiver subscribes to notifications, so the forwarder closing
    // the channel also closes every session that reads it.
    events: broadcast::Receiver<Arc<Event>>,
    live: Arc<std::sync::atomic::AtomicBool>,
    managed: bool,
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
        Arc::new(Self {
            inner: Arc::new(Adapter {
                host,
                sink,
                processes: Mutex::default(),
            }),
        })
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
        let checked_generation = process.account_limits().generation;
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
        let limits = client.request("account/rateLimits/read", Value::Null);
        let Ok((status, limits)) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(status, limits)
        })
        .await
        else {
            return false;
        };
        if let Some(auth) = status {
            (self.inner.host.publish_account)(instance, json!({"auth": auth}));
        }
        limits.ok().is_some_and(|snapshot| {
            process.publish_usage(
                instance,
                &self.inner.host.publish_account,
                &snapshot,
                Some(checked_generation),
            )
        })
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

    fn try_handle_prompt_command(&self, _: Value) -> Answer {
        // Codex does not implement a provider sign-out command in chat.
        Box::pin(async { Ok(json!({ "handled": false })) })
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
        &self,
        instance: String,
        mut input: Value,
        capabilities: Value,
    ) -> Result<Arc<dyn SessionRuntime>, AdapterError> {
        let thread_config = thread_config::ThreadConfig::from_session(&mut input);
        let id = required(&input, "providerSessionId")?.to_owned();
        let cwd = required(&input["runtimePolicy"], "cwd")?;
        let process = self.process(&instance, cwd).await?;
        let now = format!("{:.3}", jiff::Timestamp::now());
        let record = json!({
            "id": id, "driver": NAME, "providerInstanceId": instance, "status": "ready",
            "cwd": cwd, "model": input["modelSelection"]["model"], "capabilities": capabilities,
            "createdAt": now, "updatedAt": now, "lastError": null,
        });
        let opened = Opened {
            provider_session: record.as_object().expect("provider session object").clone(),
            can_resume_after_restart: true,
            background_tasks_end_with_process: true,
        };
        Ok(runtime::Runtime::new(
            id,
            instance,
            cwd.to_owned(),
            process,
            opened,
            self.sink.clone(),
            thread_config,
        ))
    }

    async fn process(&self, id: &str, cwd: &str) -> Result<Arc<Process>, AdapterError> {
        use std::sync::atomic::{AtomicBool, Ordering};
        let mut processes = self.processes.lock().await;
        if let Some(process) = processes.get(id).and_then(Weak::upgrade)
            && process.live.load(Ordering::Acquire)
        {
            return Ok(process);
        }
        processes.retain(|_, process| process.strong_count() > 0);
        let instance = (self.host.instance)(id).unwrap_or_default();
        let config = &instance["config"];
        let managed = config["setupMode"] == "managed";
        let environment = &self.host.environment;
        let lease = managed.then(|| ManagedLease::new(self.host.release_managed.clone()));
        let (binary, args, home) = if let Some(lease) = &lease {
            (self.host.prepare_managed)(id, &lease.id)
                .await?
                .into_command()?
        } else {
            let binary = configured_path(&config["binaryPath"], environment)?
                .unwrap_or_else(|| "codex".to_owned());
            let home = configured_path(&config["homePath"], environment)?;
            (binary, vec!["app-server".to_owned()], home)
        };
        let command = spawn_command(&binary, &args, home.as_deref(), environment, cwd, managed)?;
        let (session, _, mut incoming) = Session::open_with_guard(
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
        let session = Arc::new(session);
        let (send, events) = broadcast::channel(512);
        let live = Arc::new(AtomicBool::new(true));
        let process = Arc::new(Process {
            session: session.clone(),
            events,
            live: live.clone(),
            managed,
            usage: Default::default(),
            mcp_sign_ins: Default::default(),
            owners: std::sync::Mutex::default(),
        });
        let weak = Arc::downgrade(&process);
        let name = id.to_owned();
        let publish = self.host.publish_account.clone();
        tokio::spawn(async move {
            while let Some(event) = incoming.recv().await {
                if !managed
                    && let Event::Notification { method, params } = &event
                    && method == "account/rateLimits/updated"
                    && let Some(owner) = weak.upgrade()
                {
                    owner.publish_usage(&name, &publish, params, None);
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
        processes.insert(id.to_owned(), Arc::downgrade(&process));
        Ok(process)
    }
}

impl Process {
    fn account_limits(&self) -> std::sync::MutexGuard<'_, AccountLimits> {
        self.usage
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn publish_usage(
        &self,
        instance: &str,
        publish: &PublishAccount,
        response: &Value,
        checked_generation: Option<u64>,
    ) -> bool {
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
        publish(instance, json!({"usageLimits": limits}));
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
    let mut command = Command::new(binary);
    command
        .args(args)
        .current_dir(cwd)
        .env_clear()
        .envs(environment);
    if managed {
        for key in [
            "ACCESS_TOKEN",
            "T3CODE_CODEX_LAUNCH_ARGS",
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

fn configured_path(
    value: &Value,
    environment: &Environment,
) -> Result<Option<String>, AdapterError> {
    let Some(path) = value
        .as_str()
        .map(str::trim)
        .filter(|path| !path.is_empty())
    else {
        return Ok(None);
    };
    if let Some(relative) = path.strip_prefix("~/") {
        let home = environment
            .get("HOME")
            .filter(|home| Path::new(home).is_absolute())
            .ok_or_else(|| failure("The Codex path requires an absolute home directory."))?;
        return Ok(Some(
            Path::new(home)
                .join(relative)
                .to_string_lossy()
                .into_owned(),
        ));
    }
    Ok(Some(path.to_owned()))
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
    if matches!(error, Error::Closed) {
        AdapterError::Closed
    } else {
        failure(&error.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn managed_runtime_replaces_home_and_rejects_ambient_auth_overrides() {
        let prepared = ManagedSpawn {
            command: "/scratch/bin/codex".into(),
            args: vec!["app-server".into(), "-c".into(), "fixture=true".into()],
            home: "/scratch/managed".into(),
        };
        let (binary, args, home) = prepared.into_command().unwrap();
        let env = [
            ("HOME".into(), "/scratch".into()),
            ("CODEX_HOME".into(), "/scratch/other-codex".into()),
            ("OPENAI_API_KEY".into(), "fixture-key".into()),
            ("OPENAI_BASE_URL".into(), "https://example.test".into()),
            ("ACCESS_TOKEN".into(), "fixture-token".into()),
            ("T3CODE_CODEX_LAUNCH_ARGS".into(), "fixture-args".into()),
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
        assert_eq!(cmd.get_program(), "/scratch/bin/codex");
        assert_eq!(
            cmd.get_args().collect::<Vec<_>>(),
            ["app-server", "-c", "fixture=true"]
        );
        assert!(cmd.get_envs().any(|(key, value)| key == "CODEX_HOME"
            && value.is_some_and(|home| home == "/scratch/managed")));
        for key in [
            "OPENAI_API_KEY",
            "OPENAI_BASE_URL",
            "ACCESS_TOKEN",
            "T3CODE_CODEX_LAUNCH_ARGS",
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
                home: "/scratch/managed".into(),
            }
            .into_command()
            .is_err()
        );
    }
}
