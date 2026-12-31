//! Starts, checks, restarts and stops a program that speaks the framing over its stdin and
//! stdout, such as the Node program that runs the Claude agent SDK ([`Bridge`]).
//!
//! The program starts the first time something asks for it. When it exits,
//! every session it held counts as lost ([`Event::Exited`]) and the next ask
//! starts a new one. Starts are spaced by [`Options::restart_delay`], so a
//! program that keeps crashing does not spin.

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::{ExitStatus, Stdio};
use std::sync::{Arc, Weak};
use std::time::Duration;

use serde_json::{Value, json};
use tern_server_process::Child;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::{Mutex, mpsc, oneshot, watch};
use tokio::time::Instant;

use super::peer::{CallError, Handler, Peer};

/// How to run the program.
#[derive(Debug, Clone)]
pub struct Command {
    pub program: PathBuf,
    pub args: Vec<OsString>,
    /// Added to the environment `tern-server` runs in.
    pub env: Vec<(OsString, OsString)>,
    /// Starts from an empty environment instead of `tern-server`'s.
    pub clear_env: bool,
    pub current_dir: Option<PathBuf>,
}

impl Command {
    pub fn new(program: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
            args: Vec::new(),
            env: Vec::new(),
            clear_env: false,
            current_dir: None,
        }
    }

    pub fn arg(mut self, arg: impl Into<OsString>) -> Self {
        self.args.push(arg.into());
        self
    }

    pub fn env(mut self, key: impl Into<OsString>, value: impl Into<OsString>) -> Self {
        self.env.push((key.into(), value.into()));
        self
    }
}

pub struct Options {
    pub command: Command,
    /// What `initialize` carries besides the protocol version. Read at every
    /// start, so a restarted program gets what holds then.
    pub initialize: Box<dyn Fn() -> Value + Send + Sync>,
    /// Answers the program's own requests.
    pub handler: Arc<dyn Handler>,
    /// The protocol version `initialize` sends and the program must answer with, such as the
    /// Claude adapter's (`tern-server-claude`'s pipe).
    pub protocol_version: u64,
    /// How long the program gets to answer `initialize`. Run from source,
    /// Node strips TypeScript first, which takes seconds.
    pub startup_timeout: Duration,
    /// How long `shutdown` and the exit after it may take before the
    /// process is killed.
    pub shutdown_timeout: Duration,
    /// The least time between two starts.
    pub restart_delay: Duration,
}

impl Options {
    /// How to run `command`, which speaks `protocol_version`, with `handler` answering it.
    pub fn new(command: Command, handler: Arc<dyn Handler>, protocol_version: u64) -> Self {
        Self {
            command,
            initialize: Box::new(|| json!({})),
            handler,
            protocol_version,
            startup_timeout: Duration::from_secs(60),
            shutdown_timeout: Duration::from_secs(5),
            restart_delay: Duration::from_secs(1),
        }
    }
}

/// What the program reports, in order.
#[derive(Debug)]
pub enum Event {
    Notification {
        /// Which start of the program sent it.
        generation: u64,
        method: String,
        params: Value,
    },
    /// The program started `generation` exited. Its sessions are lost.
    Exited {
        generation: u64,
        status: Option<ExitStatus>,
    },
}

/// Why the program is not available.
#[derive(Debug, Clone, PartialEq)]
pub enum StartError {
    /// The process did not start.
    Spawn(String),
    /// It did not answer `initialize` in time, or failed it.
    Initialize(String),
    /// It speaks another protocol version.
    Incompatible {
        protocol_version: Option<u64>,
        /// The protocol version tern-server needs.
        expected: u64,
    },
    /// [`Bridge::shutdown`] was called.
    ShutDown,
}

impl std::fmt::Display for StartError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Spawn(error) => write!(f, "the program did not start: {error}"),
            Self::Initialize(error) => write!(f, "the program did not initialize: {error}"),
            Self::Incompatible {
                protocol_version,
                expected,
            } => write!(
                f,
                "the program speaks protocol {protocol_version:?}; tern-server needs \
                 protocol {expected}"
            ),
            Self::ShutDown => f.write_str("the program was shut down"),
        }
    }
}

impl std::error::Error for StartError {}

/// A request that did not get an answer.
#[derive(Debug, Clone, PartialEq)]
pub enum BridgeError {
    Start(StartError),
    Call(CallError),
}

impl std::fmt::Display for BridgeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Start(error) => error.fmt(f),
            Self::Call(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for BridgeError {}

/// One running bridge.
#[derive(Clone)]
pub struct Client {
    pub generation: u64,
    /// What it answered `initialize` with.
    pub info: Value,
    peer: Peer,
}

impl Client {
    pub async fn request(&self, method: &str, params: Value) -> Result<Value, CallError> {
        self.peer.request(method, params).await
    }

    pub fn notify(&self, method: &str, params: Value) -> Result<(), CallError> {
        self.peer.notify(method, params)
    }
}

struct Running {
    client: Client,
    exited: watch::Receiver<Option<Option<ExitStatus>>>,
    kill: Option<oneshot::Sender<()>>,
}

enum State {
    Stopped,
    Running(Running),
    ShutDown,
}

pub struct Bridge {
    options: Options,
    state: Mutex<State>,
    last_start: Mutex<Option<Instant>>,
    generations: std::sync::atomic::AtomicU64,
    events: mpsc::Sender<Event>,
    me: Weak<Bridge>,
}

const EVENT_QUEUE: usize = 256;
// How long notifications may still arrive after the process exited.
const DRAIN: Duration = Duration::from_secs(1);

impl Bridge {
    /// The bridge, not started yet, and the events it will report.
    pub fn new(options: Options) -> (Arc<Self>, mpsc::Receiver<Event>) {
        let (events, receiver) = mpsc::channel(EVENT_QUEUE);
        let bridge = Arc::new_cyclic(|me| Self {
            options,
            state: Mutex::new(State::Stopped),
            last_start: Mutex::new(None),
            generations: std::sync::atomic::AtomicU64::new(0),
            events,
            me: me.clone(),
        });
        (bridge, receiver)
    }

    /// The running bridge, started first when it is not running.
    pub async fn client(&self) -> Result<Client, StartError> {
        let mut state = self.state.lock().await;
        match &*state {
            State::ShutDown => return Err(StartError::ShutDown),
            State::Running(running) if !running.client.peer.is_closed() => {
                return Ok(running.client.clone());
            }
            _ => {}
        }
        let running = self.start().await?;
        let client = running.client.clone();
        *state = State::Running(running);
        Ok(client)
    }

    /// The running bridge, without starting one.
    pub async fn running(&self) -> Option<Client> {
        match &*self.state.lock().await {
            State::Running(running) if !running.client.peer.is_closed() => {
                Some(running.client.clone())
            }
            _ => None,
        }
    }

    /// Sends a request, starting the bridge first when needed.
    pub async fn request(&self, method: &str, params: Value) -> Result<Value, BridgeError> {
        let client = self.client().await.map_err(BridgeError::Start)?;
        client
            .request(method, params)
            .await
            .map_err(BridgeError::Call)
    }

    /// Asks the bridge to stop, then closes its input, and kills it when it
    /// takes longer than [`Options::shutdown_timeout`]. It is not started
    /// again.
    pub async fn shutdown(&self) {
        let mut state = self.state.lock().await;
        let State::Running(mut running) = std::mem::replace(&mut *state, State::ShutDown) else {
            return;
        };
        let timeout = self.options.shutdown_timeout;
        let _ = tokio::time::timeout(timeout, running.client.request("shutdown", json!({}))).await;
        running.client.peer.close_input();
        let exited = tokio::time::timeout(timeout, running.exited.wait_for(Option::is_some))
            .await
            .is_ok();
        if !exited && let Some(kill) = running.kill.take() {
            let _ = kill.send(());
            let _ = running.exited.wait_for(Option::is_some).await;
        }
    }

    async fn start(&self) -> Result<Running, StartError> {
        {
            let mut last_start = self.last_start.lock().await;
            if let Some(last) = *last_start {
                let next = last + self.options.restart_delay;
                if next > Instant::now() {
                    tokio::time::sleep_until(next).await;
                }
            }
            *last_start = Some(Instant::now());
        }
        let generation = self
            .generations
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            + 1;
        let command = &self.options.command;
        let mut process = tokio::process::Command::new(&command.program);
        if command.clear_env {
            process.env_clear();
        }
        process
            .args(&command.args)
            .envs(command.env.iter().map(|(key, value)| (key, value)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(dir) = &command.current_dir {
            process.current_dir(dir);
        }
        let started = Instant::now();
        let mut child = tern_server_process::spawn(&mut process).map_err(|error| {
            StartError::Spawn(format!("{}: {error}", command.program.display()))
        })?;
        // It finishes what must not be cut short (a sign-in's renewal) after the server is gone,
        // and stops by itself once its input ends.
        if let Err(error) = child.tree().release() {
            tracing::warn!(%error, "the program may be cut short when the server ends");
        }
        let pid = child.id();
        let (Some(stdin), Some(stdout), Some(stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            return Err(StartError::Spawn(
                "the program started without all three standard I/O pipes".to_owned(),
            ));
        };
        tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                tracing::info!(target: "tern_server::bridge", generation, "{line}");
            }
        });

        let (notifications_tx, mut notifications) = mpsc::channel(EVENT_QUEUE);
        let (peer, reading) = Peer::spawn(
            stdout,
            stdin,
            self.options.handler.clone(),
            notifications_tx,
        );
        let events = self.events.clone();
        let (exited_tx, exited) = watch::channel(None);
        let (kill, killed) = oneshot::channel();
        let mut killed = Some(killed);
        let me = self.me.clone();
        let monitor_peer = peer.clone();
        tokio::spawn(async move {
            let forward = |notification: super::peer::Notification| Event::Notification {
                generation,
                method: notification.method,
                params: notification.params,
            };
            let mut open = true;
            let status = loop {
                tokio::select! {
                    biased;
                    status = wait(&mut child, &mut killed) => break status,
                    next = notifications.recv() => match next {
                        Some(notification) => {
                            let _ = events.send(forward(notification)).await;
                        }
                        None => {
                            open = false;
                            // The process can lose its transport while it still waits for input.
                            // Give a normal exit time to settle before terminating it.
                            break match tokio::time::timeout(DRAIN, wait(&mut child, &mut killed)).await {
                                Ok(status) => status,
                                Err(_) => {
                                    let _ = child.start_kill();
                                    tokio::time::timeout(DRAIN, child.wait()).await.ok().and_then(Result::ok)
                                }
                            };
                        }
                    },
                }
            };
            // What it wrote before exiting still counts, so `Exited` comes
            // after it. A process it left behind may hold the pipe open, so
            // this waits only briefly.
            while open {
                match tokio::time::timeout(DRAIN, notifications.recv()).await {
                    Ok(Some(notification)) => {
                        let _ = events.send(forward(notification)).await;
                    }
                    _ => open = false,
                }
            }
            monitor_peer.close();
            reading.abort();
            // On Windows this ends what the program left running, before anyone hears it exited.
            if let Err(error) = child.tree().end() {
                tracing::warn!(generation, %error, "could not end what the program left running");
            }
            exited_tx.send_replace(Some(status));
            if let Some(bridge) = me.upgrade() {
                bridge.forget(generation).await;
            }
            tracing::info!(generation, ?status, "the program exited");
            let _ = events.send(Event::Exited { generation, status }).await;
        });

        let mut running = Running {
            client: Client {
                generation,
                info: Value::Null,
                peer,
            },
            exited,
            kill: Some(kill),
        };
        let mut params = (self.options.initialize)();
        if let Value::Object(fields) = &mut params {
            fields.insert(
                "protocolVersion".into(),
                json!(self.options.protocol_version),
            );
        }
        let answer = tokio::time::timeout(
            self.options.startup_timeout,
            running.client.request("initialize", params),
        )
        .await;
        let info = match answer {
            Ok(Ok(info)) => info,
            Ok(Err(error)) => {
                stop(&mut running).await;
                return Err(StartError::Initialize(error.to_string()));
            }
            Err(_) => {
                stop(&mut running).await;
                return Err(StartError::Initialize(format!(
                    "no answer within {:?}",
                    self.options.startup_timeout
                )));
            }
        };
        let protocol_version = info.get("protocolVersion").and_then(Value::as_u64);
        if protocol_version != Some(self.options.protocol_version) {
            let error = StartError::Incompatible {
                protocol_version,
                expected: self.options.protocol_version,
            };
            stop(&mut running).await;
            return Err(error);
        }
        tracing::info!(
            generation,
            pid,
            startup_ms = %crate::millis(started),
            "the program started",
        );
        running.client.info = info;
        Ok(running)
    }

    /// Marks generation `generation` stopped, unless a newer one runs.
    async fn forget(&self, generation: u64) {
        let mut state = self.state.lock().await;
        if let State::Running(running) = &*state
            && running.client.generation == generation
        {
            *state = State::Stopped;
        }
    }
}

/// Waits for the process to exit, killing it first when `killed` fires.
/// `killed` is cleared once it resolved, so a later call does not poll it
/// again.
async fn wait(child: &mut Child, killed: &mut Option<oneshot::Receiver<()>>) -> Option<ExitStatus> {
    if let Some(receiver) = killed {
        let kill = tokio::select! {
            status = child.wait() => return status.ok(),
            result = receiver => result.is_ok(),
        };
        *killed = None;
        if kill {
            let _ = child.kill().await;
        }
    }
    child.wait().await.ok()
}

/// Kills a bridge that failed to start and waits for it to exit.
async fn stop(running: &mut Running) {
    if let Some(kill) = running.kill.take() {
        let _ = kill.send(());
    }
    let _ = running.exited.wait_for(Option::is_some).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::peer::NoRequests;

    #[tokio::test]
    async fn process_that_loses_its_transport_is_reaped() {
        let command = Command::new(tern_server_stand_ins::python().unwrap())
            .arg("-c")
            .arg(
                r#"import os, sys
sys.stdin.readline()
print('{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}', flush=True)
sys.stdin.readline()
os.close(1)
sys.stdin.readline()"#,
            );
        let (bridge, mut events) = Bridge::new(Options::new(command, Arc::new(NoRequests), 1));
        tokio::time::timeout(crate::PATIENCE, async {
            let client = bridge.client().await.unwrap();
            assert_eq!(client.request("closeOutput", Value::Null).await, Err(CallError::Closed));
            assert!(matches!(
                events.recv().await,
                Some(Event::Exited { generation, status: Some(_) }) if generation == client.generation
            ));
        })
        .await
        .unwrap();
    }
}
