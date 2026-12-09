//! The provider registry's side of Antigravity for the sessions the Rust ACP adapter runs
//! (step 18k). The bridge keeps the instances' sign-in, installation, profile and model list
//! until step 18o (`bridge/src/antigravitySessions.ts`), so a managed instance's spawn, its
//! version check, the catalog's default model and what the sessions report go there. The
//! methods are in `docs/server-orchestration.md` ("Provider bridge").

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tern_server_acp::antigravity::host::{AntigravityHost, PreparedSpawn};
use tern_server_acp::rpc::AcpError;
use tern_server_bridge::{Bridge, BridgeError, CallError};
use tokio::sync::{mpsc, watch};

/// A spawn can wait for an installation another start is updating, and for the profile's setup.
const PREPARE_TIMEOUT: Duration = Duration::from_secs(5 * 60);
/// The version check and the default model read what the registry already holds.
const ASK_TIMEOUT: Duration = Duration::from_secs(60);
/// How long a stop the registry asks for waits for the agent to end.
const STOP_TIMEOUT: Duration = Duration::from_secs(10);

/// Where the asks go: the bridge, or a test's stand-in.
pub(crate) trait Registry: Send + Sync + 'static {
    /// A request, with its error's message.
    fn ask(&self, method: &'static str, params: Value)
    -> BoxFuture<'static, Result<Value, String>>;
    /// A notification, sent only while the registry runs.
    fn tell(&self, method: &'static str, params: Value) -> BoxFuture<'static, ()>;
}

/// The bridge as the registry.
pub(crate) struct BridgeRegistry(pub Arc<Bridge>);

impl Registry for BridgeRegistry {
    fn ask(
        &self,
        method: &'static str,
        params: Value,
    ) -> BoxFuture<'static, Result<Value, String>> {
        let bridge = self.0.clone();
        Box::pin(async move {
            bridge
                .request(method, params)
                .await
                .map_err(|error| match error {
                    BridgeError::Call(CallError::Failed(error)) => error.message,
                    error => error.to_string(),
                })
        })
    }

    fn tell(&self, method: &'static str, params: Value) -> BoxFuture<'static, ()> {
        let bridge = self.0.clone();
        Box::pin(async move {
            if let Some(client) = bridge.running().await
                && let Err(error) = client.notify(method, params)
            {
                tracing::warn!(method, %error, "the provider bridge did not hear an Antigravity session");
            }
        })
    }
}

/// The leases tern's agents run under, each with the switch that stops its agent.
#[derive(Default)]
pub struct Leases {
    stops: Mutex<HashMap<String, Arc<watch::Sender<bool>>>>,
    next: AtomicU64,
}

impl Leases {
    fn open(&self) -> (String, watch::Receiver<bool>) {
        let id = format!("agy-{}", self.next.fetch_add(1, Ordering::Relaxed) + 1);
        let (stop, stopped) = watch::channel(false);
        self.lock().insert(id.clone(), Arc::new(stop));
        (id, stopped)
    }

    fn close(&self, id: &str) {
        self.lock().remove(id);
    }

    /// `antigravity.stopProcess`: the registry's sign-in or sign-out stops the lease's agent,
    /// and waits until it is gone, as it waits for a process of its own.
    pub async fn stop(&self, id: &str) {
        let Some(stop) = self.lock().get(id).cloned() else {
            return;
        };
        stop.send_replace(true);
        // The runtime's stop task holds the only receiver until the agent is killed.
        if tokio::time::timeout(STOP_TIMEOUT, stop.closed())
            .await
            .is_err()
        {
            tracing::warn!(lease = id, "an Antigravity agent did not stop in time");
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Arc<watch::Sender<bool>>>> {
        self.stops.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The registry's side of the Antigravity instances: what `tern-server-acp`'s flavor asks.
pub(crate) struct RegistryAntigravity {
    registry: Arc<dyn Registry>,
    leases: Arc<Leases>,
    /// The providers' snapshot (`ServerProvider[]`).
    providers: Arc<dyn Fn() -> Value + Send + Sync>,
    /// Notifications, sent in order by one task.
    told: mpsc::UnboundedSender<(&'static str, Value)>,
}

impl RegistryAntigravity {
    pub(crate) fn new(
        registry: Arc<dyn Registry>,
        leases: Arc<Leases>,
        providers: Arc<dyn Fn() -> Value + Send + Sync>,
    ) -> Self {
        let (told, mut telling) = mpsc::unbounded_channel::<(&'static str, Value)>();
        let teller = registry.clone();
        tokio::spawn(async move {
            while let Some((method, params)) = telling.recv().await {
                teller.tell(method, params).await;
            }
        });
        Self {
            registry,
            leases,
            providers,
            told,
        }
    }

    fn tell(&self, method: &'static str, params: Value) {
        let _ = self.told.send((method, params));
    }
}

/// A lease asked for whose spawn is not answered yet: dropped before it is, as on a timeout
/// or when the session's open stopped, it ends.
struct Pending {
    leases: Arc<Leases>,
    told: mpsc::UnboundedSender<(&'static str, Value)>,
    id: String,
    answered: bool,
}

impl Drop for Pending {
    fn drop(&mut self) {
        if !self.answered {
            self.leases.close(&self.id);
            let _ = self
                .told
                .send(("antigravity.release", json!({ "leaseId": self.id })));
        }
    }
}

fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| item.as_str().map(str::to_owned))
        .collect()
}

impl AntigravityHost for RegistryAntigravity {
    fn prepare_spawn(
        &self,
        instance_id: &str,
        cwd: &str,
        thread_env: Option<HashMap<String, String>>,
    ) -> BoxFuture<'static, Result<PreparedSpawn, AcpError>> {
        let (lease_id, stop) = self.leases.open();
        let mut params = json!({ "instanceId": instance_id, "leaseId": lease_id, "cwd": cwd });
        if let Some(env) = thread_env {
            params["threadEnv"] = json!(env);
        }
        let ask = self.registry.ask("antigravity.prepareSpawn", params);
        let mut pending = Pending {
            leases: self.leases.clone(),
            told: self.told.clone(),
            id: lease_id,
            answered: false,
        };
        Box::pin(async move {
            let answer = match tokio::time::timeout(PREPARE_TIMEOUT, ask).await {
                Ok(Ok(answer)) => answer,
                Ok(Err(detail)) => {
                    // The registry ended the lease itself.
                    pending.answered = true;
                    pending.leases.close(&pending.id);
                    return Err(AcpError::transport(detail));
                }
                Err(_) => {
                    return Err(AcpError::transport(
                        "Antigravity's setup did not finish in time. Try again.",
                    ));
                }
            };
            let Some(command) = answer["command"].as_str() else {
                return Err(AcpError::transport("Antigravity's setup named no program."));
            };
            let env = answer["env"]
                .as_object()
                .into_iter()
                .flatten()
                .filter_map(|(key, value)| Some((key.clone(), value.as_str()?.to_owned())))
                .collect();
            pending.answered = true;
            Ok(PreparedSpawn {
                command: command.to_owned(),
                args: strings(&answer["args"]),
                env,
                lease_id: pending.id.clone(),
                profile_directory: answer["profileDirectory"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
                auth_method: answer["authMethod"].as_str().unwrap_or_default().to_owned(),
                stop: Some(stop),
            })
        })
    }

    fn check_version(
        &self,
        lease_id: &str,
        version: Option<String>,
    ) -> BoxFuture<'static, Result<(), AcpError>> {
        let mut params = json!({ "leaseId": lease_id });
        if let Some(version) = version {
            params["version"] = json!(version);
        }
        let ask = self.registry.ask("antigravity.checkVersion", params);
        Box::pin(async move {
            match tokio::time::timeout(ASK_TIMEOUT, ask).await {
                Ok(Ok(_)) => Ok(()),
                Ok(Err(detail)) => Err(AcpError::transport(detail)),
                Err(_) => Err(AcpError::transport(
                    "Antigravity's version check did not finish in time. Try again.",
                )),
            }
        })
    }

    fn release(&self, lease_id: &str) {
        self.leases.close(lease_id);
        self.tell("antigravity.release", json!({ "leaseId": lease_id }));
    }

    fn session_started(&self, instance_id: &str, started: Value, cwd: &str, resumed: bool) {
        self.tell(
            "antigravity.sessionStarted",
            json!({ "instanceId": instance_id, "started": started, "cwd": cwd, "resumed": resumed }),
        );
    }

    fn session_event(&self, instance_id: &str, event: Value, cwd: &str) {
        self.tell(
            "antigravity.sessionEvent",
            json!({ "instanceId": instance_id, "event": event, "cwd": cwd }),
        );
    }

    fn auth_required(&self, instance_id: &str, lease_id: Option<&str>) {
        let mut params = json!({ "instanceId": instance_id });
        if let Some(lease_id) = lease_id {
            params["leaseId"] = json!(lease_id);
        }
        self.tell("antigravity.authRequired", params);
    }

    fn default_model(&self, instance_id: &str) -> BoxFuture<'static, Option<String>> {
        let ask = self.registry.ask(
            "antigravity.defaultModel",
            json!({ "instanceId": instance_id }),
        );
        Box::pin(async move {
            let answer = tokio::time::timeout(ASK_TIMEOUT, ask).await.ok()?.ok()?;
            answer["model"].as_str().map(str::to_owned)
        })
    }

    fn provider(&self, instance_id: &str) -> Option<Value> {
        (self.providers)()
            .as_array()?
            .iter()
            .find(|provider| provider["instanceId"] == instance_id)
            .cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The registry: what it was asked and told, and its answers.
    #[derive(Default)]
    struct FakeRegistry {
        heard: Mutex<Vec<Value>>,
        answers: Mutex<HashMap<&'static str, Result<Value, String>>>,
        /// Asks that never answer.
        silent: bool,
    }

    impl FakeRegistry {
        fn answer(&self, method: &'static str, answer: Result<Value, String>) {
            self.answers.lock().unwrap().insert(method, answer);
        }

        fn heard(&self) -> Vec<Value> {
            self.heard.lock().unwrap().clone()
        }
    }

    impl Registry for Arc<FakeRegistry> {
        fn ask(
            &self,
            method: &'static str,
            params: Value,
        ) -> BoxFuture<'static, Result<Value, String>> {
            self.heard
                .lock()
                .unwrap()
                .push(json!({ "ask": method, "params": params }));
            let answer = self.answers.lock().unwrap().get(method).cloned();
            let silent = self.silent;
            Box::pin(async move {
                if silent {
                    std::future::pending::<()>().await;
                }
                answer.unwrap_or(Ok(Value::Null))
            })
        }

        fn tell(&self, method: &'static str, params: Value) -> BoxFuture<'static, ()> {
            self.heard
                .lock()
                .unwrap()
                .push(json!({ "tell": method, "params": params }));
            Box::pin(async {})
        }
    }

    fn host(registry: &Arc<FakeRegistry>, leases: &Arc<Leases>) -> RegistryAntigravity {
        RegistryAntigravity::new(
            Arc::new(registry.clone()),
            leases.clone(),
            Arc::new(|| {
                json!([
                    { "instanceId": "other", "slashCommands": [] },
                    { "instanceId": "agy", "slashCommands": [{ "name": "goal" }] },
                ])
            }),
        )
    }

    async fn told(registry: &FakeRegistry, count: usize) -> Vec<Value> {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let told: Vec<Value> = registry
                    .heard()
                    .into_iter()
                    .filter(|heard| heard.get("tell").is_some())
                    .collect();
                if told.len() >= count {
                    return told;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the registry is told")
    }

    #[tokio::test]
    async fn a_managed_spawn_runs_under_a_lease_the_registry_can_stop() {
        let registry = Arc::new(FakeRegistry::default());
        registry.answer(
            "antigravity.prepareSpawn",
            Ok(json!({
                "command": "/managed/agy",
                "args": ["acp", "--app-data-dir", "antigravity-acp"],
                "env": { "GEMINI_HOME": "/profile" },
                "profileDirectory": "/profile",
                "authMethod": "oauth-personal",
            })),
        );
        let leases = Arc::new(Leases::default());
        let host = host(&registry, &leases);
        let env = HashMap::from([("TOKEN".to_owned(), "t".to_owned())]);
        let prepared = host.prepare_spawn("agy", "/work", Some(env)).await.unwrap();
        assert_eq!(
            registry.heard()[0],
            json!({ "ask": "antigravity.prepareSpawn", "params": {
                "instanceId": "agy", "leaseId": "agy-1", "cwd": "/work", "threadEnv": { "TOKEN": "t" },
            } })
        );
        assert_eq!(prepared.command, "/managed/agy");
        assert_eq!(prepared.args, ["acp", "--app-data-dir", "antigravity-acp"]);
        assert_eq!(prepared.env["GEMINI_HOME"], "/profile");
        assert_eq!(
            (
                prepared.lease_id.as_str(),
                prepared.profile_directory.as_str()
            ),
            ("agy-1", "/profile")
        );
        assert_eq!(prepared.auth_method, "oauth-personal");

        // The registry's stop flips the switch and waits until the agent is gone.
        let mut stopped = prepared.stop.unwrap();
        let stopping = tokio::spawn({
            let leases = leases.clone();
            async move { leases.stop("agy-1").await }
        });
        stopped.wait_for(|stop| *stop).await.unwrap();
        assert!(!stopping.is_finished());
        drop(stopped);
        tokio::time::timeout(Duration::from_secs(10), stopping)
            .await
            .expect("the stop ends with the agent")
            .unwrap();

        host.release("agy-1");
        assert_eq!(
            told(&registry, 1).await,
            [json!({ "tell": "antigravity.release", "params": { "leaseId": "agy-1" } })]
        );
        // A released lease has nothing left to stop.
        leases.stop("agy-1").await;
    }

    #[tokio::test]
    async fn a_spawn_the_registry_refuses_or_never_answers_ends_its_lease() {
        let registry = Arc::new(FakeRegistry::default());
        registry.answer(
            "antigravity.prepareSpawn",
            Err("Sign in to Antigravity first.".to_owned()),
        );
        let leases = Arc::new(Leases::default());
        let host = host(&registry, &leases);
        let error = host.prepare_spawn("agy", "/work", None).await.unwrap_err();
        assert!(matches!(
            error,
            AcpError::Transport { detail: Some(detail), .. } if detail == "Sign in to Antigravity first."
        ));
        assert!(leases.lock().is_empty());

        let silent = Arc::new(FakeRegistry {
            silent: true,
            ..FakeRegistry::default()
        });
        let host = super::RegistryAntigravity::new(
            Arc::new(silent.clone()),
            leases.clone(),
            Arc::new(|| json!([])),
        );
        let open = host.prepare_spawn("agy", "/work", None);
        assert!(
            tokio::time::timeout(Duration::from_millis(20), open)
                .await
                .is_err()
        );
        assert!(leases.lock().is_empty());
        assert_eq!(
            told(&silent, 1).await,
            [json!({ "tell": "antigravity.release", "params": { "leaseId": "agy-2" } })]
        );
    }

    #[tokio::test]
    async fn the_registry_checks_the_version_and_hears_the_sessions_in_order() {
        let registry = Arc::new(FakeRegistry::default());
        let leases = Arc::new(Leases::default());
        let host = host(&registry, &leases);
        host.check_version("agy-1", Some("1.5.0".to_owned()))
            .await
            .unwrap();
        registry.answer(
            "antigravity.checkVersion",
            Err("Antigravity 1.0.0 only serves allowlisted editors.".to_owned()),
        );
        let refused = host.check_version("agy-1", None).await.unwrap_err();
        assert!(matches!(
            refused,
            AcpError::Transport { detail: Some(detail), .. }
                if detail == "Antigravity 1.0.0 only serves allowlisted editors."
        ));
        registry.answer(
            "antigravity.defaultModel",
            Ok(json!({ "model": "gemini-3-pro" })),
        );
        assert_eq!(
            host.default_model("agy").await.as_deref(),
            Some("gemini-3-pro")
        );
        assert_eq!(
            host.provider("agy").unwrap()["slashCommands"][0]["name"],
            "goal"
        );
        assert!(host.provider("missing").is_none());

        host.session_started("agy", json!({ "sessionId": "s1" }), "/work", true);
        host.session_event(
            "agy",
            json!({ "_tag": "AvailableCommandsUpdated", "availableCommands": [] }),
            "/work",
        );
        host.auth_required("agy", Some("agy-1"));
        host.auth_required("local", None);
        let told: Vec<Value> = told(&registry, 4)
            .await
            .into_iter()
            .map(|told| told["tell"].clone())
            .collect();
        assert_eq!(
            told,
            [
                "antigravity.sessionStarted",
                "antigravity.sessionEvent",
                "antigravity.authRequired",
                "antigravity.authRequired",
            ]
        );
        let heard = registry.heard();
        assert!(
            heard.contains(&json!({ "ask": "antigravity.checkVersion", "params": {
            "leaseId": "agy-1", "version": "1.5.0",
        } }))
        );
        assert!(
            heard.contains(&json!({ "tell": "antigravity.sessionStarted", "params": {
            "instanceId": "agy", "started": { "sessionId": "s1" }, "cwd": "/work", "resumed": true,
        } }))
        );
        assert!(
            heard.contains(&json!({ "tell": "antigravity.authRequired", "params": {
            "instanceId": "agy", "leaseId": "agy-1",
        } }))
        );
    }
}
