//! Route opt-in Codex sessions to an app-server shared by the provider instance.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Weak};

use serde_json::{Value, json};
use tern_server_bridge::codec::RpcError;
use tern_server_provider::adapter::{Answer, Opened, SessionRuntime};
use tern_server_provider::{AdapterError, EventSink, ProviderAdapter};
use tokio::process::Command;
use tokio::sync::{Mutex, broadcast};

use crate::methods::{Capabilities, ClientInfo, Initialize};
use crate::{Error, Event, Session};

mod history;
mod requests;
mod runtime;

const NAME: &str = "codex";

type Instance = Arc<dyn Fn(&str) -> Option<Value> + Send + Sync>;
type Environment = HashMap<String, String>;

pub struct CodexAdapter {
    inner: Arc<Adapter>,
    bridge: Arc<dyn ProviderAdapter>,
}

struct Adapter {
    instance: Instance,
    environment: Environment,
    version: String,
    sink: EventSink,
    processes: Mutex<HashMap<String, Weak<Process>>>,
}

struct Process {
    session: Arc<Session>,
    // Only the receiver subscribes to notifications, so the forwarder closing
    // the channel also closes every session that reads it.
    events: broadcast::Receiver<Arc<Event>>,
    live: Arc<std::sync::atomic::AtomicBool>,
    owners: std::sync::Mutex<HashMap<String, String>>,
}

impl CodexAdapter {
    pub fn new(
        instance: Instance,
        environment: Environment,
        version: String,
        sink: EventSink,
        bridge: Arc<dyn ProviderAdapter>,
    ) -> Arc<Self> {
        Arc::new(Self {
            inner: Arc::new(Adapter {
                instance,
                environment,
                version,
                sink,
                processes: Mutex::default(),
            }),
            bridge,
        })
    }
}

impl ProviderAdapter for CodexAdapter {
    fn name(&self) -> &'static str {
        NAME
    }

    fn capabilities(&self, instance_id: &str) -> Answer {
        self.bridge.capabilities(instance_id)
    }

    fn plan_selection_transition(&self, instance_id: &str, input: Value) -> Answer {
        self.bridge.plan_selection_transition(instance_id, input)
    }

    fn try_handle_prompt_command(&self, input: Value) -> Answer {
        self.bridge.try_handle_prompt_command(input)
    }

    fn open_session(&self, instance_id: &str, input: Value) -> Answer<Arc<dyn SessionRuntime>> {
        let inner = self.inner.clone();
        let instance = instance_id.to_owned();
        let capabilities = self.capabilities(instance_id);
        Box::pin(async move {
            let capabilities = capabilities.await?;
            inner.open(instance, input, capabilities).await
        })
    }
}

impl Adapter {
    async fn open(
        &self,
        instance: String,
        input: Value,
        capabilities: Value,
    ) -> Result<Arc<dyn SessionRuntime>, AdapterError> {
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
        let instance = (self.instance)(id).unwrap_or_default();
        let config = &instance["config"];
        // Managed credentials and their shadow home are owned by the existing provider service.
        if config["setupMode"] == "managed" {
            return Err(unsupported(
                "Managed Codex sessions are not available on the opt-in Rust adapter.",
            ));
        }
        let binary = configured_path(&config["binaryPath"], &self.environment)?
            .unwrap_or_else(|| "codex".to_owned());
        let mut command = Command::new(binary);
        command
            .arg("app-server")
            .current_dir(cwd)
            .env_clear()
            .envs(&self.environment);
        if let Some(home) = configured_path(&config["homePath"], &self.environment)? {
            if !Path::new(&home).is_absolute() {
                return Err(failure(
                    "The configured Codex home must resolve to an absolute path.",
                ));
            }
            command.env("CODEX_HOME", home);
        }
        let (session, _, mut incoming) = Session::open(
            command,
            Initialize {
                client_info: ClientInfo {
                    name: "tern".to_owned(),
                    title: "tern".to_owned(),
                    version: self.version.clone(),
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
            owners: std::sync::Mutex::default(),
        });
        let weak = Arc::downgrade(&process);
        tokio::spawn(async move {
            while let Some(event) = incoming.recv().await {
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
