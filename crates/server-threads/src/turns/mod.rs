//! Turns in own mode (`docs/server-orchestration.md`, "Turns in own mode"): a user's message
//! starts a run (`intake`), the `provider-turn.start` effect opens a provider session through the
//! bridge and starts the turn (`start`), the session's events are ingested as the run's events
//! (`run`, `ingest`, `stream`, `batch`) until the turn ends and the run is settled, and the
//! `checkpoint.capture` effect records the run's checkpoint (`checkpoint`). A session is let go
//! of when a command detaches it or once it stayed idle (`sessions`).
//!
//! Ported from `Orchestrator.ts` (`dispatchMessage`), `ProviderTurnStartService.ts`,
//! `RunExecutionService.ts`, `ProviderEventIngestor.ts`, `ProviderCommitBatch.ts`,
//! `assistantStreaming.ts`, `CheckpointCaptureService.ts` and the parts of `EventSink.ts` and
//! `ProjectionStore.ts` these write through (`write`).

pub mod batch;
pub mod boundary;
mod checkpoint;
mod children;
pub mod commands;
pub mod continuation;
mod control;
pub use control::SteerFailed;
mod diff;
pub mod fork;
mod handoff;
pub use tern_server_provider::ids;
pub mod imported;
mod ingest;
pub mod intake;
pub mod manual;
pub mod queue;
pub mod recovery;
pub mod restart_note;
pub mod rollback;
mod run;
pub mod schemas;
pub mod selection;
mod sessions;
mod start;
pub mod steer;
pub(crate) mod stores;
pub mod stream;
pub(crate) mod subagents;
pub mod switch;
pub mod write;

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use futures_util::future::BoxFuture;
use serde_json::{Map, Value, json};
use tokio::sync::mpsc;

use self::batch::Batcher;
use crate::db::Database;
use crate::reads::Viewers;
use crate::settings::Settings;
use tern_server_bridge::{self as bridge, Bridge, RpcError};

/// A provider session the bridge holds for one thread (`ProviderSessionManager`'s record).
pub(crate) struct Session {
    /// The provider session's id, which is also the bridge's.
    pub id: String,
    /// The app thread it serves. A thread can hold more than one: a scheduled task's fresh
    /// session stays up beside the conversation's.
    pub thread_id: String,
    pub instance_id: String,
    pub driver: String,
    /// What the adapter reports of the session (`runtime.providerSession`): as it opened, then
    /// as each `provider_session.updated` left it.
    pub provider_session: Mutex<Map<String, Value>>,
    /// The bridge methods its runtime has (`session.open`'s `operations`).
    pub operations: Vec<String>,
    /// The load key (`providerThreadLoadKey`) of the provider thread each app thread has
    /// loaded in this session.
    pub loaded: Mutex<HashMap<String, String>>,
    /// Where the session's events go: every run that ingests them (`eventSubscribers`).
    pub hub: Arc<Hub>,
    /// The runs that ingest its events now. A run whose subagents outlive its turn keeps
    /// ingesting beside the next one.
    pub consumers: std::sync::atomic::AtomicUsize,
    /// A turn runs on it (`busyTurns`), which keeps it from the idle release.
    pub busy: std::sync::atomic::AtomicBool,
    /// The idle release scheduled once its last turn ended.
    pub idle_release: Mutex<Option<tokio::task::AbortHandle>>,
    /// The bridge that held it exited: the turn under way ends, and the session is released then.
    pub gone: std::sync::atomic::AtomicBool,
    /// Its provider process is gone (the bridge exited, or the session ended on its own), so
    /// work that outlived its turn can never report again.
    pub lost: std::sync::atomic::AtomicBool,
    /// The thread and the MCP credential it was opened with, revoked when it closes.
    pub mcp_credential: Mutex<Option<(String, String)>>,
    /// Its background tasks and tool calls end with its process
    /// (`backgroundTasksEndWithProcess`), so its release ends them.
    pub ends_work_with_process: bool,
}

/// The runs subscribed to a session's events (`makeEventSubscription`): each gets every event
/// published after it subscribed, and decides which are its own.
#[derive(Default)]
pub(crate) struct Hub {
    subscribers: Mutex<Vec<mpsc::UnboundedSender<Value>>>,
    closed: std::sync::atomic::AtomicBool,
}

impl Hub {
    /// The events published from now on, until the session closes.
    pub fn subscribe(&self) -> mpsc::UnboundedReceiver<Value> {
        let (sender, receiver) = mpsc::unbounded_channel();
        if !self.closed.load(std::sync::atomic::Ordering::SeqCst) {
            self.subscribers
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(sender);
        }
        receiver
    }

    /// Hands an event to every live subscriber.
    pub fn publish(&self, event: &Value) {
        self.subscribers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retain(|subscriber| subscriber.send(event.clone()).is_ok());
    }

    /// Ends every subscription: the session's events stop.
    pub fn close(&self) {
        self.closed.store(true, std::sync::atomic::Ordering::SeqCst);
        self.subscribers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
    }
}

/// Runs a thread's pending effects.
pub type EffectsRunner = Box<dyn Fn(&str) + Send + Sync>;

/// Dispatches a command the server sends itself, as a client's is dispatched.
pub type CommandSender = Box<dyn Fn(Value) -> BoxFuture<'static, ()> + Send + Sync>;

/// Takes a continuation a provider offered (`continuation.offer`).
pub type ContinuationHandler = Box<dyn Fn(&Value) + Send + Sync>;

/// What runs turns: the bridge, the sessions it holds and the commit batcher.
pub struct Turns {
    db: Arc<Database>,
    settings: Arc<Settings>,
    batcher: Arc<Batcher>,
    bridge: OnceLock<Arc<Bridge>>,
    /// The live sessions, by session id.
    sessions: tokio::sync::Mutex<HashMap<String, Arc<Session>>>,
    /// Where each session's events go, by session id.
    routes: Arc<Mutex<HashMap<String, Arc<Hub>>>>,
    /// Runs a thread's pending effects, once something queued one.
    run_effects: OnceLock<EffectsRunner>,
    /// Sends the commands the server dispatches itself, once `Threads` provides it.
    commands: OnceLock<CommandSender>,
    /// What takes the continuations providers offer, which `Threads` provides.
    continuations: OnceLock<ContinuationHandler>,
    /// How long an idle session stays, when set for every driver (`sessions`).
    idle_timeout: Mutex<Option<std::time::Duration>>,
    /// Each thread's latest predicted next prompt (`promptSuggestionStore`), most recently
    /// updated last.
    suggestions: tokio::sync::watch::Sender<Vec<(String, Value)>>,
    /// The agent tools' credentials, which sessions get when they open (`mcp`).
    pub mcp: Arc<crate::mcp::Mcp>,
}

/// `MAX_PROMPT_SUGGESTIONS`: suggestions outlive their sessions, so only the most recently
/// updated threads keep one.
const MAX_PROMPT_SUGGESTIONS: usize = 256;

impl Turns {
    pub fn new(db: Arc<Database>, settings: Arc<Settings>, viewers: Arc<Viewers>) -> Arc<Self> {
        Arc::new(Self {
            batcher: Batcher::new(db.clone(), viewers),
            db,
            settings,
            bridge: OnceLock::new(),
            sessions: tokio::sync::Mutex::default(),
            routes: Arc::default(),
            run_effects: OnceLock::new(),
            commands: OnceLock::new(),
            continuations: OnceLock::new(),
            idle_timeout: Mutex::new(None),
            suggestions: tokio::sync::watch::Sender::new(Vec::new()),
            mcp: crate::mcp::Mcp::new(),
        })
    }

    /// Hands the effects runner over, which `Threads` provides.
    pub fn set_effects_runner(&self, run: EffectsRunner) {
        let _ = self.run_effects.set(run);
    }

    /// Hands the command sender over, which `Threads` provides.
    pub fn set_command_sender(&self, send: CommandSender) {
        let _ = self.commands.set(send);
    }

    /// Hands the continuation handler over, which `Threads` provides.
    pub fn set_continuation_handler(&self, handle: ContinuationHandler) {
        let _ = self.continuations.set(handle);
    }

    pub(crate) fn run_effects_later(&self, thread_id: &str) {
        if let Some(run) = self.run_effects.get() {
            run(thread_id);
        }
    }

    /// Uses `bridge` to run turns and routes its events to sessions. A bridge that exits ends
    /// every session it held.
    pub fn attach(
        self: &Arc<Self>,
        bridge: Arc<Bridge>,
        mut events: mpsc::Receiver<bridge::Event>,
    ) {
        if self.bridge.set(bridge).is_err() {
            return;
        }
        let turns = Arc::downgrade(self);
        tokio::spawn(async move {
            while let Some(event) = events.recv().await {
                let Some(turns) = turns.upgrade() else { return };
                match event {
                    bridge::Event::Notification { method, params, .. } => {
                        turns.route(&method, params).await;
                    }
                    bridge::Event::Exited { .. } => {
                        tracing::warn!("the provider bridge exited; its sessions ended");
                        for session in turns.sessions.lock().await.values() {
                            session
                                .lost
                                .store(true, std::sync::atomic::Ordering::SeqCst);
                        }
                        let hubs = std::mem::take(
                            &mut *turns
                                .routes
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner),
                        );
                        for hub in hubs.values() {
                            hub.close();
                        }
                        let ended = std::mem::take(&mut *turns.sessions.lock().await);
                        turns.end_sessions(ended).await;
                    }
                }
            }
        });
    }

    async fn route(&self, method: &str, params: Value) {
        if method == "continuation.offer" {
            if let Some(handle) = self.continuations.get() {
                handle(&params);
            }
            return;
        }
        let Some(session_id) = params["sessionId"].as_str() else {
            return;
        };
        match method {
            "session.event" => {
                // The session's pump keeps suggestions out of the run, as upstream's does.
                let event = &params["event"];
                if event["type"] == "prompt_suggestion.updated" {
                    self.suggest(event);
                    return;
                }
                let hub = self
                    .routes
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .get(session_id)
                    .cloned();
                let Some(hub) = hub else { return };
                // The session's own record and what belongs to no turn are written here; runs
                // never take them.
                if event["type"] == "provider_session.updated" {
                    self.persist_session_update(session_id, event).await;
                }
                if let Some(thread_id) = session_scoped_thread(event) {
                    self.ingest_session_scoped(session_id, &thread_id, event)
                        .await;
                    return;
                }
                hub.publish(event);
            }
            "session.ended" => {
                if let Some(error) = params.get("error") {
                    tracing::warn!(session = session_id, %error, "a provider session failed");
                }
                if let Some(session) = self.live_session(session_id).await {
                    session
                        .lost
                        .store(true, std::sync::atomic::Ordering::SeqCst);
                }
                self.unroute(session_id);
                self.sessions
                    .lock()
                    .await
                    .retain(|_, session| session.id != session_id);
            }
            _ => {}
        }
    }

    /// Stops routing a session's events, which ends every run's subscription to them.
    pub(super) fn unroute(&self, session_id: &str) {
        let hub = self
            .routes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(session_id);
        if let Some(hub) = hub {
            hub.close();
        }
    }

    /// `persistProviderSessionUpdate`: the session's update recorded for the thread it serves.
    async fn persist_session_update(&self, session_id: &str, event: &Value) {
        let Some(session) = self.live_session(session_id).await else {
            return;
        };
        let db = self.db.clone();
        let payload = event["providerSession"]
            .as_object()
            .cloned()
            .unwrap_or_default();
        *session
            .provider_session
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = payload.clone();
        let written = tokio::task::spawn_blocking(move || {
            db.write(|transaction| {
                let mut events = [write::Domain {
                    kind: "provider-session.updated",
                    thread_id: session.thread_id.clone(),
                    driver: Some(session.driver.clone()),
                    provider_instance_id: Some(session.instance_id.clone()),
                    occurred_at: crate::threads::thread::iso(
                        jiff::Timestamp::now().as_millisecond(),
                    ),
                    payload,
                    ..write::Domain::default()
                }];
                let writers = [write::Writer {
                    command_id: None,
                    provider_session_id: Some(&session.id),
                }];
                let mut batch = batch::Batch::default();
                start::write_events(transaction, &mut batch, &mut events, &writers)?;
                batch.finish(transaction)
            })
        })
        .await;
        if !matches!(written, Ok(Ok(()))) {
            tracing::warn!(
                session = session_id,
                "a provider session's status was not recorded"
            );
        }
    }

    /// What a session reports outside any turn (a request with no turn, a session's own
    /// provider thread or command), ingested for its thread at once, as upstream's session pump
    /// does, since it can arrive before a run subscribes.
    async fn ingest_session_scoped(&self, session_id: &str, thread_id: &str, event: &Value) {
        let Some(session) = self.live_session(session_id).await else {
            return;
        };
        let attached_only = event["type"] == "provider_thread.updated"
            || (event["type"] == "turn_item.updated"
                && event["turnItem"]["type"] == "command_execution");
        if attached_only && session.thread_id != thread_id {
            return;
        }
        let (db, thread_id, event) = (self.db.clone(), thread_id.to_owned(), event.clone());
        let written = tokio::task::spawn_blocking(move || {
            db.write(|transaction| {
                let input = ingest::Input {
                    thread_id: &thread_id,
                    run_id: None,
                    node_id: None,
                    provider_instance_id: &session.instance_id,
                };
                let mut batch = batch::Batch::default();
                let mut events = ingest::normalize(transaction, &mut batch, &input, &event)?;
                let writers = vec![
                    write::Writer {
                        command_id: None,
                        provider_session_id: Some(&session.id),
                    };
                    events.len()
                ];
                start::write_events(transaction, &mut batch, &mut events, &writers)?;
                batch.finish(transaction)
            })
        })
        .await;
        if !matches!(written, Ok(Ok(()))) {
            tracing::warn!(session = session_id, "a session's event was not ingested");
        }
    }

    /// Keeps a thread's predicted next prompt, replacing the one before.
    fn suggest(&self, event: &Value) {
        let Some(thread_id) = event["threadId"].as_str() else {
            return;
        };
        let suggestion = json!({ "runId": event["runId"], "text": event["text"] });
        self.suggestions.send_modify(|suggestions| {
            suggestions.retain(|(thread, _)| thread != thread_id);
            suggestions.push((thread_id.to_owned(), suggestion));
            let over = suggestions.len().saturating_sub(MAX_PROMPT_SUGGESTIONS);
            suggestions.drain(..over);
        });
    }

    /// The suggestions, and each change to them (`subscribePromptSuggestion`).
    pub fn suggestions(&self) -> tokio::sync::watch::Receiver<Vec<(String, Value)>> {
        self.suggestions.subscribe()
    }

    /// The `checkpoint.capture` effect.
    pub fn capture_checkpoint(
        &self,
        thread_id: &str,
        run_id: &str,
        scope_id: &str,
    ) -> Result<(), String> {
        checkpoint::capture(&self.db, self.bridge(), thread_id, run_id, scope_id)
    }

    /// Reconciles the work a restart or shutdown left (`recovery`); after a restart, runs the
    /// effects left to run.
    pub async fn recover(&self, trigger: recovery::Trigger) {
        let db = self.db.clone();
        let settings = self.settings.current();
        let continues = move |project_id: &str| continues_after_restart(&settings, project_id);
        match tokio::task::spawn_blocking(move || recovery::recover(&db, trigger, &continues)).await
        {
            Ok(Ok(threads)) if trigger == recovery::Trigger::Startup => {
                for thread_id in threads {
                    self.run_effects_later(&thread_id);
                }
            }
            Ok(Ok(_)) => {}
            Ok(Err(error)) => tracing::warn!(%error, "recovery did not finish"),
            Err(error) => tracing::warn!(%error, "recovery did not finish"),
        }
    }

    /// The bridge, once one is attached.
    fn bridge(&self) -> Option<&Arc<Bridge>> {
        self.bridge.get()
    }

    /// One request to the bridge, which starts it if it is not running.
    pub(crate) async fn ask_bridge(&self, method: &str, params: Value) -> Result<Value, String> {
        let bridge = self
            .bridge()
            .ok_or_else(|| "the provider bridge is not attached".to_owned())?;
        bridge
            .request(method, params)
            .await
            .map_err(|error| error.to_string())
    }

    /// A notification to the bridge only while it runs.
    pub(crate) async fn notify_running_bridge(&self, method: &str, params: Value) {
        let Some(bridge) = self.bridge() else {
            return;
        };
        if let Some(client) = bridge.running().await
            && let Err(error) = client.notify(method, params)
        {
            tracing::warn!(method, %error, "a notification did not reach the provider bridge");
        }
    }

    /// One request to the bridge only while it runs: `None` when it does not, since a bridge
    /// that is not running holds no terminals.
    pub(crate) async fn ask_running_bridge(
        &self,
        method: &str,
        params: Value,
    ) -> Result<Option<Value>, String> {
        let Some(bridge) = self.bridge() else {
            return Ok(None);
        };
        let Some(client) = bridge.running().await else {
            return Ok(None);
        };
        client
            .request(method, params)
            .await
            .map(Some)
            .map_err(|error| error.to_string())
    }

    /// Stops every terminal of the thread and deletes their history
    /// (`ResourceCleanupService.cleanupTerminals`), which the terminals' bridge runs.
    pub(crate) async fn close_terminals(&self, thread_id: &str) -> Result<(), String> {
        self.ask_running_bridge("terminals.closeThread", json!({ "threadId": thread_id }))
            .await
            .map(drop)
    }

    /// Closes the thread's device sessions, so other threads can claim the devices
    /// (`ResourceCleanupService.cleanupDevices`).
    pub(crate) async fn close_devices(&self, thread_id: &str) -> Result<(), String> {
        self.ask_running_bridge("devices.closeThread", json!({ "threadId": thread_id }))
            .await
            .map(drop)
    }

    /// Whether a terminal of the thread still runs a program (`hasActiveSubprocess`).
    pub(crate) async fn has_active_terminal(&self, thread_id: &str) -> bool {
        matches!(
            self.ask_running_bridge(
                "terminals.hasActiveSubprocess",
                json!({ "threadId": thread_id })
            )
            .await,
            Ok(Some(Value::Bool(true)))
        )
    }

    /// The settings as they are now.
    pub(crate) fn settings(&self) -> Value {
        self.settings.current()
    }

    /// What a settled thread's terminals do (`TerminalManager.closeOnSettle`).
    pub(crate) async fn settle_terminals(&self, thread_id: &str) {
        if let Err(error) = self
            .ask_running_bridge("terminals.closeOnSettle", json!({ "threadId": thread_id }))
            .await
        {
            tracing::warn!(thread_id, %error, "closing a settled thread's terminals failed");
        }
    }

    /// Whether a project's threads continue a turn a restart cut short.
    pub(crate) fn continues_after_restart(&self, project_id: &str) -> bool {
        continues_after_restart(&self.settings.current(), project_id)
    }

    /// The streaming mode of a thread's project (`responseStreamingMode`).
    fn streaming_mode(&self, project_id: &str) -> stream::Mode {
        let settings = self.settings.current();
        let mode = settings["projectSettingsOverrides"][project_id]["responseStreamingMode"]
            .as_str()
            .or_else(|| settings["responseStreamingMode"].as_str());
        match mode {
            Some("turn") => stream::Mode::Turn,
            _ => stream::Mode::Paragraph,
        }
    }
}

/// `sessionScopedArtifactThreadId`: the thread of an event that belongs to the session rather
/// than to a turn, which the session pump ingests itself.
fn session_scoped_thread(event: &Value) -> Option<String> {
    let thread = |value: &Value| value.as_str().map(str::to_owned);
    match event["type"].as_str()? {
        "provider_thread.updated" if event["sessionScoped"] == true => {
            thread(&event["providerThread"]["appThreadId"])
        }
        "runtime_request.updated" if event["runtimeRequest"]["providerTurnId"].is_null() => {
            thread(&event["threadId"])
        }
        "node.updated"
            if event["node"]["runId"].is_null() && !event["node"]["runtimeRequestId"].is_null() =>
        {
            thread(&event["node"]["threadId"])
        }
        "turn_item.updated" => {
            let item = &event["turnItem"];
            if item["type"] == "command_execution" {
                return (event["sessionScoped"] == true)
                    .then(|| thread(&item["threadId"]))
                    .flatten();
            }
            (item["runId"].is_null()
                && matches!(
                    item["type"].as_str(),
                    Some("approval_request" | "user_input_request")
                ))
            .then(|| thread(&item["threadId"]))
            .flatten()
        }
        _ => None,
    }
}

/// `continueThreadsAfterServerUpdate`, as a project's settings resolve it.
fn continues_after_restart(settings: &Value, project_id: &str) -> bool {
    settings["projectSettingsOverrides"][project_id]["continueThreadsAfterServerUpdate"]
        .as_bool()
        .or_else(|| settings["continueThreadsAfterServerUpdate"].as_bool())
        .unwrap_or(true)
}

impl intake::Providers for Turns {
    fn driver(&self, instance_id: &str) -> Result<String, String> {
        if self.bridge().is_none() {
            return Err("a turn without the provider bridge (set TERN_NODE)".into());
        }
        let settings = self.settings.current();
        let instance = &settings["providerInstances"][instance_id];
        if instance["enabled"] == false {
            return Err(format!("a turn on the disabled provider {instance_id}"));
        }
        match instance["driver"].as_str() {
            Some(driver) => Ok(driver.to_owned()),
            // Every built-in driver but the ACP registry has an instance named after it that the
            // settings need not list (`deriveProviderInstanceConfigMap`).
            None if DEFAULT_INSTANCE_DRIVERS.contains(&instance_id) => Ok(instance_id.to_owned()),
            None => Err(format!(
                "a turn on {instance_id}, which the settings do not list"
            )),
        }
    }
}

/// The built-in drivers that have a default instance, whose id is the driver's
/// (`BUILT_IN_DRIVERS` in `provider/builtInDrivers.ts`, `defaultInstanceIdForDriver`).
const DEFAULT_INSTANCE_DRIVERS: [&str; 10] = [
    "codex",
    "claudeAgent",
    "cursor",
    "grok",
    "fx",
    "opencode",
    "antigravity",
    "kiro",
    "pi",
    "muse",
];

/// Answers the bridge's questions: own mode stores no credentials and holds no wakes yet.
pub struct Questions;

impl bridge::Handler for Questions {
    fn request(&self, method: String, _: Value) -> BoxFuture<'static, Result<Value, RpcError>> {
        Box::pin(async move {
            match method.as_str() {
                "credentials.get" => Ok(json!({ "value": null })),
                "thread.hasPendingWake" => Ok(json!(false)),
                _ => Err(RpcError::method_not_found(&method)),
            }
        })
    }
}

/// Writes events the server records with no command, as upstream's services write through
/// `EventSink` (a notice on a run): positions, rows, the touches and the projected sequence.
pub(crate) fn write_server_events(
    transaction: &rusqlite::Transaction<'_>,
    events: &mut [write::Domain],
) -> rusqlite::Result<()> {
    let mut batch = batch::Batch::default();
    let writers = vec![write::Writer::default(); events.len()];
    start::write_events(transaction, &mut batch, events, &writers)?;
    batch.finish(transaction)
}
