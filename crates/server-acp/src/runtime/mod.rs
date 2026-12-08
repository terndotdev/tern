//! One agent process and its root ACP session (`AcpSessionRuntime.ts`): the handshake, the
//! session it opens, loads, resumes or forks, its configuration, prompts and cancels, and the
//! parsed events of its updates.
//!
//! - [`start`]: `initialize`, authentication and the first session; [`session`]: loading,
//!   resuming and forking another, with the replay-idle readiness of `session/load`.
//! - [`updates`]: `session/update` as [`RuntimeEvent`]s, with the assistant's text split into
//!   segments and tool calls merged.
//! - [`prompt`]: `session/prompt` one at a time, and `session/cancel`.
//! - [`config`]: modes, models and configuration options.
//!
//! What the agent asks of the client (permissions, questions, files, terminals, extensions)
//! goes to the [`ClientHandler`] the runtime was made with.

pub mod config;
pub mod prompt;
pub mod session;
pub mod start;
pub mod updates;

use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tern_server_bridge::codec::RpcError;
use tokio::sync::{mpsc, oneshot, watch};

use crate::model::SessionLoadGate;
use crate::rpc::{AcpError, AgentProcess, Connection, Handler, Spawn};

pub use start::StartResult;
pub use updates::RuntimeEvent;

/// How long a startup request waits for its answer (`startupRequestTimeout`).
pub const STARTUP_REQUEST_TIMEOUT: Duration = Duration::from_secs(90);
/// How long `session/load` may take (`defaultSessionLoadTimeout`).
pub const SESSION_LOAD_TIMEOUT: Duration = Duration::from_secs(90);
/// How long replay must stay quiet to count as loaded (`defaultSessionLoadReplayIdleGap`).
pub const SESSION_LOAD_REPLAY_IDLE_GAP: Duration = Duration::from_secs(2);
/// How long a cancel waits for its prompt (`defaultCancelTimeout`).
pub const CANCEL_TIMEOUT: Duration = Duration::from_secs(15);

/// How `session/load` or `session/resume` reopens a session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResumeMethod {
    Load,
    Resume,
}

/// What a cancel does to the prompt it stops (`cancelBehavior`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CancelBehavior {
    /// The prompt's call ends at once, as cancelled.
    #[default]
    Interrupt,
    /// The prompt runs until the agent answers it.
    WaitForPrompt,
}

/// `AcpSessionRuntimeOptions`, as far as tern's drivers set them.
#[derive(Debug, Clone, Default)]
pub struct Options {
    pub spawn: Spawn,
    pub cwd: String,
    pub resume_session_id: Option<String>,
    pub resume_method: Option<ResumeMethod>,
    /// Replay going quiet counts as loaded, for agents whose `session/load` may never answer.
    pub session_load_replay_idle_readiness: bool,
    /// `interruptPromptOnCancel`, which defaults to true in the runtime.
    pub interrupt_prompt_on_cancel: Option<bool>,
    pub cancel_behavior: CancelBehavior,
    pub cancel_meta: Option<Value>,
    pub initialize_meta: Option<Value>,
    /// `clientCapabilities` as the adapter builds them.
    pub client_capabilities: Value,
    /// `clientInfo`.
    pub client_info: Value,
    pub auth_method_id: Option<String>,
    pub authenticate_eagerly: bool,
    /// `false` surfaces an auth-required error at once.
    pub authenticate_on_auth_required: Option<bool>,
    pub mcp_servers: Vec<Value>,
    pub acp_mcp_servers: Vec<Value>,
    pub http_mcp_servers: Vec<Value>,
    pub additional_directories: Vec<String>,
    pub extra_roots: Vec<String>,
    /// Model ids the agent takes although it does not list them.
    pub custom_models: Vec<String>,
}

/// The MCP servers one activation offers, instead of the runtime's own.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Activation {
    pub mcp_servers: Vec<Value>,
    pub acp_mcp_servers: Vec<Value>,
    pub http_mcp_servers: Vec<Value>,
}

/// What the agent asks and tells the client besides `session/update`.
pub trait ClientHandler: Send + Sync + 'static {
    /// A request (`session/request_permission`, `elicitation/create`, `fs/*`, `terminal/*`, an
    /// extension), answered with what the future returns.
    fn request(
        &self,
        request_id: String,
        method: String,
        params: Value,
    ) -> BoxFuture<'static, Result<Value, AcpError>>;

    /// A decoded `session/update`, after the runtime applied it, replays included.
    fn session_update(&self, notification: Value) -> BoxFuture<'static, ()> {
        let _ = notification;
        Box::pin(async {})
    }

    /// A notification that is not `session/update`.
    fn notification(&self, method: String, params: Value) -> BoxFuture<'static, ()> {
        let _ = (method, params);
        Box::pin(async {})
    }

    /// Whether the answer to `request_id` reached the agent's input.
    fn responded(&self, request_id: String, written: Result<(), AcpError>) {
        let _ = (request_id, written);
    }

    /// The agent's connection ended (`onTermination`).
    fn terminated(&self, error: AcpError) -> BoxFuture<'static, ()> {
        let _ = error;
        Box::pin(async {})
    }

    /// A `session/update` that did not decode (`onUndecodableNotification`).
    fn undecodable(&self, method: &str, payload: &Value) {
        let _ = (method, payload);
    }
}

/// The runtime. Clones share it.
#[derive(Clone)]
pub struct AcpRuntime {
    inner: Arc<Inner>,
}

pub(crate) struct Inner {
    pub(crate) options: Options,
    pub(crate) connection: Connection,
    /// `None` for a runtime on in-memory pipes, in tests.
    pub(crate) process: Option<AgentProcess>,
    pub(crate) handler: Arc<dyn ClientHandler>,
    pub(crate) state: Mutex<State>,
    /// `notificationSemaphore`: updates are applied one at a time, and setup steps that must
    /// not interleave with them hold it too.
    pub(crate) notifications: tokio::sync::Mutex<()>,
    pub(crate) prompt_serialization: tokio::sync::Mutex<()>,
    pub(crate) prompt_dispatch: Arc<tokio::sync::Mutex<()>>,
    pub(crate) session_load: tokio::sync::Mutex<()>,
    pub(crate) initialize_flight: tokio::sync::Mutex<()>,
    pub(crate) start_flight: tokio::sync::Mutex<()>,
    pub(crate) events: mpsc::UnboundedSender<RuntimeEvent>,
    pub(crate) config_options: watch::Sender<Vec<Value>>,
    /// The assistant items' runtime id (`assistantItemRuntimeId`).
    pub(crate) assistant_item_runtime_id: String,
    pub(crate) closed: watch::Sender<bool>,
    /// The `session/load` replaying, apart from [`State`] so replay idle can poll it.
    pub(crate) load_gate: Mutex<Option<SessionLoadGate>>,
}

/// What the runtime keeps between calls.
#[derive(Default)]
pub(crate) struct State {
    pub(crate) mode_state: Option<crate::model::AcpSessionModeState>,
    pub(crate) tool_calls: updates::ToolCalls,
    pub(crate) assistant_segment: updates::AssistantSegment,
    pub(crate) initialize: Option<Value>,
    pub(crate) started: Option<StartResult>,
    /// Startup metadata updates that arrived while the session was being set up.
    pub(crate) starting: bool,
    pub(crate) startup_metadata: Vec<Value>,
    pub(crate) termination: Option<AcpError>,
    pub(crate) stopping: bool,
    pub(crate) session_change_count: u64,
    pub(crate) config_option_updates: u64,
    pub(crate) active_prompt: Option<prompt::ActivePrompt>,
    pub(crate) assistant_updates_open: bool,
    pub(crate) late_load: Option<session::LateLoad>,
    /// Late loads so far, so each has its own generation.
    pub(crate) late_loads: u64,
}

impl AcpRuntime {
    /// Starts the agent's process and connects to it. Nothing is sent before
    /// [`AcpRuntime::initialize`] or [`AcpRuntime::start`].
    pub fn spawn(
        options: Options,
        handler: Arc<dyn ClientHandler>,
    ) -> Result<(Self, mpsc::UnboundedReceiver<RuntimeEvent>), AcpError> {
        let (process, stdin, stdout) = AgentProcess::spawn(&options.spawn)?;
        Ok(Self::connect(
            options,
            handler,
            Some(process),
            stdout,
            stdin,
        ))
    }

    /// A runtime on the given pipes.
    pub(crate) fn connect<R, W>(
        options: Options,
        handler: Arc<dyn ClientHandler>,
        process: Option<AgentProcess>,
        reader: R,
        writer: W,
    ) -> (Self, mpsc::UnboundedReceiver<RuntimeEvent>)
    where
        R: tokio::io::AsyncRead + Unpin + Send + 'static,
        W: tokio::io::AsyncWrite + Unpin + Send + 'static,
    {
        let (events, receiver) = mpsc::unbounded_channel();
        let (config_options, _) = watch::channel(Vec::new());
        let (closed, _) = watch::channel(false);
        let inner = Arc::new_cyclic(|weak: &Weak<Inner>| {
            let connection = Connection::spawn(
                reader,
                writer,
                Arc::new(Wire {
                    runtime: weak.clone(),
                }),
            );
            Inner {
                options,
                connection,
                process,
                handler,
                state: Mutex::new(State {
                    assistant_updates_open: true,
                    ..State::default()
                }),
                notifications: tokio::sync::Mutex::new(()),
                prompt_serialization: tokio::sync::Mutex::new(()),
                prompt_dispatch: Arc::new(tokio::sync::Mutex::new(())),
                session_load: tokio::sync::Mutex::new(()),
                initialize_flight: tokio::sync::Mutex::new(()),
                start_flight: tokio::sync::Mutex::new(()),
                events,
                config_options,
                assistant_item_runtime_id: uuid::Uuid::new_v4().to_string(),
                closed,
                load_gate: Mutex::new(None),
            }
        });
        (Self { inner }, receiver)
    }

    pub(crate) fn inner(&self) -> &Arc<Inner> {
        &self.inner
    }

    /// The agent process's id.
    pub fn pid(&self) -> Option<u32> {
        self.inner.process.as_ref().and_then(AgentProcess::pid)
    }

    /// The configuration options now.
    pub fn config_options(&self) -> Vec<Value> {
        self.inner.config_options.borrow().clone()
    }

    /// The configuration options, then each change.
    pub fn config_option_changes(&self) -> watch::Receiver<Vec<Value>> {
        self.inner.config_options.subscribe()
    }

    /// The session's modes, when it has them.
    pub fn mode_state(&self) -> Option<crate::model::AcpSessionModeState> {
        self.inner.lock().mode_state.clone()
    }

    /// A raw request to the agent (`request`).
    pub async fn request(&self, method: &str, params: Value) -> Result<Value, AcpError> {
        self.inner.ensure_connected()?;
        self.inner.call(method, params, None).await
    }

    /// A raw notification to the agent (`notify`).
    pub fn notify(&self, method: &str, params: Value) -> Result<(), AcpError> {
        self.inner.ensure_connected()?;
        self.inner.connection.notify(method, params)
    }

    /// Stops the runtime: no more events are applied, and the process is stopped.
    /// Turns true once the runtime is closed or its connection ended.
    pub(crate) fn closed(&self) -> watch::Receiver<bool> {
        self.inner.closed.subscribe()
    }

    pub async fn close(&self) {
        self.inner.lock().stopping = true;
        self.inner.closed.send_replace(true);
        if let Some(process) = &self.inner.process {
            process.kill().await;
        }
    }

    /// Retires a runtime whose agent misbehaved (`retireRuntime`): its termination is recorded
    /// and its process stopped.
    pub async fn retire(&self, error: AcpError) {
        self.inner.record_termination(error).await;
        if let Some(process) = &self.inner.process {
            process.kill().await;
        }
    }

    /// Waits until the events queued so far were taken (`drainEvents`). With no prompt running,
    /// late assistant text is dropped from here on.
    pub async fn drain_events(&self) {
        if self.inner.lock().stopping {
            return;
        }
        let (acknowledge, acknowledged) = oneshot::channel();
        {
            let _permit = self.inner.notifications.lock().await;
            let mut state = self.inner.lock();
            if state.active_prompt.is_none() {
                state.assistant_updates_open = false;
                updates::close_assistant_segment(&mut state, &self.inner.events);
            }
            let _ = self.inner.events.send(RuntimeEvent::Barrier(acknowledge));
        }
        let mut closed = self.inner.closed.subscribe();
        tokio::select! {
            _ = acknowledged => {}
            _ = closed.wait_for(|closed| *closed) => {}
        }
    }
}

impl Inner {
    pub(crate) fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(crate) fn load_gate(&self) -> std::sync::MutexGuard<'_, Option<SessionLoadGate>> {
        self.load_gate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// `ensureConnected`.
    pub(crate) fn ensure_connected(&self) -> Result<(), AcpError> {
        let state = self.lock();
        if let Some(error) = &state.termination {
            return Err(error.clone());
        }
        if state.stopping {
            return Err(AcpError::transport("The ACP session runtime is closed."));
        }
        Ok(())
    }

    /// A request to the agent, with the process's stderr in the error when it exited.
    pub(crate) async fn call(
        &self,
        method: &str,
        params: Value,
        queued: Option<oneshot::Sender<()>>,
    ) -> Result<Value, AcpError> {
        match self.connection.request(method, params, queued).await {
            Ok(value) => Ok(value),
            Err(error) => Err(self.enrich(error).await),
        }
    }

    /// A request that counts as a write to the session (`runLoggedSessionWrite`).
    pub(crate) async fn session_write(
        &self,
        method: &str,
        params: Value,
    ) -> Result<Value, AcpError> {
        self.lock().session_change_count += 1;
        self.call(method, params, None).await
    }

    /// A startup request bounded by [`STARTUP_REQUEST_TIMEOUT`].
    pub(crate) async fn startup_call(
        &self,
        method: &str,
        params: Value,
    ) -> Result<Value, AcpError> {
        match tokio::time::timeout(STARTUP_REQUEST_TIMEOUT, self.call(method, params, None)).await {
            Ok(outcome) => outcome,
            Err(_) => Err(AcpError::call(
                method,
                format!("{method} timed out waiting for RPC response"),
            )),
        }
    }

    /// `enrichProcessExitWithStderr`: an exit gets its code, signal and the end of stderr.
    pub(crate) async fn enrich(&self, error: AcpError) -> AcpError {
        let AcpError::ProcessExited {
            code,
            signal,
            stderr,
        } = &error
        else {
            return error;
        };
        let (mut code, mut signal) = (*code, signal.clone());
        if code.is_none()
            && signal.is_none()
            && let Some(process) = &self.process
            && let Some(status) = process.exit_status(Duration::from_millis(250)).await
        {
            code = status.code;
            signal = status.signal.map(crate::rpc::process::signal_name);
        }
        let stderr = match stderr {
            Some(stderr) if !stderr.trim().is_empty() => Some(stderr.clone()),
            _ => {
                let Some(process) = &self.process else {
                    return AcpError::ProcessExited {
                        code,
                        signal,
                        stderr: None,
                    };
                };
                process.settle_stderr().await;
                let excerpt = crate::stderr::sanitize_acp_stderr_excerpt(
                    &process.stderr_tail(),
                    &home_directory(),
                );
                (!excerpt.is_empty()).then_some(excerpt)
            }
        };
        AcpError::ProcessExited {
            code,
            signal,
            stderr,
        }
    }

    /// `recordTermination`: the first termination closes the assistant's segment, queues
    /// `ConnectionTerminated` and tells the handler.
    pub(crate) async fn record_termination(&self, error: AcpError) {
        if self.lock().stopping {
            return;
        }
        let enriched = self.enrich(error).await;
        {
            let mut state = self.lock();
            if state.termination.is_some() {
                return;
            }
            state.termination = Some(enriched.clone());
            updates::close_assistant_segment(&mut state, &self.events);
        }
        let _ = self
            .events
            .send(RuntimeEvent::ConnectionTerminated(enriched.clone()));
        self.handler.terminated(enriched).await;
        self.closed.send_replace(true);
    }
}

fn home_directory() -> String {
    std::env::var("HOME").unwrap_or_default()
}

/// The connection's handler: `session/update` is the runtime's, the rest the client handler's.
struct Wire {
    runtime: Weak<Inner>,
}

impl Handler for Wire {
    fn notification(&self, method: String, params: Value) -> BoxFuture<'static, ()> {
        let Some(runtime) = self.runtime.upgrade() else {
            return Box::pin(async {});
        };
        Box::pin(async move {
            if method == "session/update" {
                updates::receive(&runtime, params).await;
            } else {
                runtime.handler.notification(method, params).await;
            }
        })
    }

    fn request(
        &self,
        request_id: String,
        method: String,
        params: Value,
    ) -> BoxFuture<'static, Result<Value, RpcError>> {
        let Some(runtime) = self.runtime.upgrade() else {
            return Box::pin(async { Err(RpcError::new(-32603, "Internal error")) });
        };
        let answer = runtime.handler.request(request_id, method, params);
        Box::pin(async move { answer.await.map_err(|error| error.to_rpc_error()) })
    }

    fn responded(&self, request_id: String, written: Result<(), AcpError>) {
        if let Some(runtime) = self.runtime.upgrade() {
            runtime.handler.responded(request_id, written);
        }
    }

    fn terminated(&self, error: AcpError) -> BoxFuture<'static, ()> {
        let Some(runtime) = self.runtime.upgrade() else {
            return Box::pin(async {});
        };
        Box::pin(async move { runtime.record_termination(error).await })
    }
}

/// `{}`.
pub(crate) fn empty() -> Value {
    json!({})
}

#[cfg(test)]
mod tests;
