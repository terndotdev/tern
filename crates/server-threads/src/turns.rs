//! Turns in own mode (`docs/server-orchestration.md`, "Turns in own mode"): a user's message
//! starts a run (`intake`), the `provider-turn.start` effect opens a provider session through the
//! instance's adapter (`tern-server-provider`'s registry) and starts the turn (`start`), the
//! session's events are ingested as the run's events (`run`, `ingest`, `stream`, `batch`) until
//! the turn ends and the run is settled, and the `checkpoint.capture` effect records the run's
//! checkpoint (`checkpoint`). A session is let go of when a command detaches it or once it stayed
//! idle (`sessions`).
//!
//! Ported from `Orchestrator.ts` (`dispatchMessage`), `ProviderTurnStartService.ts`,
//! `RunExecutionService.ts`, `ProviderEventIngestor.ts`, `ProviderCommitBatch.ts`,
//! `assistantStreaming.ts`, `CheckpointCaptureService.ts` and the parts of `EventSink.ts` and
//! `ProjectionStore.ts` these write through (`write`).

pub mod batch;
pub mod boundary;
mod checkpoint;
pub mod continuation;
mod control;
pub use control::SteerFailed;
mod diff;
pub mod fork;
mod handoff;
mod pull_context;
pub use pull_context::pull_context;
pub use tern_server_provider::ids;
pub mod imported;
mod ingest;
pub mod intake;
pub mod manual;
pub mod queue;
pub mod recovery;
pub mod rollback;
mod run;
pub mod selection;
mod sessions;
mod side_chat;
mod start;
pub mod steer;
pub(crate) mod stores;
pub(crate) mod subagents;
pub mod switch;
pub mod write;

use tern_server_threads_model::turns::children;
pub use tern_server_threads_model::turns::{commands, restart_note, schemas, stream};

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use futures_util::future::BoxFuture;
use serde_json::{Map, Value, json};
use tokio::sync::mpsc;

use self::batch::Batcher;
pub use self::sessions::BackgroundWaitError;
use crate::db::Database;
use crate::reads::Viewers;
use crate::settings::Settings;
use tern_server_provider::event::OfferGuard;
use tern_server_provider::{AdapterError, ProviderAdapter, Registry, SessionEvent, SessionRuntime};
use tern_server_terminals::manager::{CloseInput, TerminalManager};
use tern_server_terminals::ports::AgentGuard;
use tern_server_terminals::scripts::{self, RunScriptInput};

/// A provider session an adapter holds for one thread (`ProviderSessionManager`'s record).
pub(crate) struct Session {
    /// The provider session's id, which is also its runtime's.
    pub id: String,
    /// The app thread it serves. A thread can hold more than one: a scheduled task's fresh
    /// session stays up beside the conversation's.
    pub thread_id: String,
    pub instance_id: String,
    pub driver: String,
    /// What the adapter reports of the session (`runtime.providerSession`): as it opened, then
    /// as each `provider_session.updated` left it.
    pub provider_session: Mutex<Map<String, Value>>,
    /// The adapter's runtime of the session.
    pub runtime: Arc<dyn SessionRuntime>,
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
    /// The adapter that held it exited: the turn under way ends, and the session is released then.
    pub gone: std::sync::atomic::AtomicBool,
    /// Its provider process is gone (its adapter exited, or the session ended on its own), so
    /// work that outlived its turn can never report again.
    pub lost: std::sync::atomic::AtomicBool,
    /// The thread and the MCP credential it was opened with, revoked when it closes.
    pub mcp_credential: Mutex<Option<(String, String)>>,
    /// Its background tasks and tool calls end with its process
    /// (`backgroundTasksEndWithProcess`), so its release ends them.
    pub ends_work_with_process: bool,
    /// Keeps port discovery aware that an agent process may have started a listener.
    pub _agent_guard: Option<AgentGuard>,
}

/// The runs subscribed to a session's events (`makeEventSubscription`): each gets every event
/// published after it subscribed, and decides which are its own.
#[derive(Default)]
pub(crate) struct Hub {
    /// The adapter whose session it is.
    adapter: &'static str,
    subscribers: Mutex<Vec<mpsc::UnboundedSender<Value>>>,
    closed: std::sync::atomic::AtomicBool,
}

impl Hub {
    /// The hub of a session `adapter` opens.
    pub fn new(adapter: &'static str) -> Self {
        Self {
            adapter,
            ..Self::default()
        }
    }

    /// The events published from now on, until the session closes.
    pub fn subscribe(&self) -> mpsc::UnboundedReceiver<Value> {
        let (sender, receiver) = mpsc::unbounded_channel();
        if let Some(mut subscribers) = self.subscribers()
            && !self.closed.load(std::sync::atomic::Ordering::SeqCst)
        {
            subscribers.push(sender);
        }
        receiver
    }

    /// Hands an event to every live subscriber.
    pub fn publish(&self, event: &Value) {
        if let Some(mut subscribers) = self.subscribers() {
            subscribers.retain(|subscriber| subscriber.send(event.clone()).is_ok());
        }
    }

    /// Ends every subscription: the session's events stop.
    pub fn close(&self) {
        self.closed.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(mut subscribers) = self.subscribers() {
            subscribers.clear();
        }
    }

    fn subscribers(&self) -> Option<std::sync::MutexGuard<'_, Vec<mpsc::UnboundedSender<Value>>>> {
        match self.subscribers.lock() {
            Ok(subscribers) => Some(subscribers),
            Err(poisoned) => {
                self.closed.store(true, std::sync::atomic::Ordering::SeqCst);
                let mut subscriptions = poisoned.into_inner();
                if !subscriptions.is_empty() {
                    tracing::error!(
                        "the provider event subscriptions are poisoned; ending every subscription"
                    );
                    subscriptions.clear();
                }
                None
            }
        }
    }
}

/// Runs a thread's pending effects.
pub type EffectsRunner = Box<dyn Fn(&str) + Send + Sync>;

/// Dispatches a command the server sends itself, as a client's is dispatched.
pub type CommandSender = Box<dyn Fn(Value) -> BoxFuture<'static, ()> + Send + Sync>;

/// Takes a continuation an adapter offered: the request, with its callbacks.
pub type ContinuationHandler = Box<dyn Fn(&Value, OfferGuard) + Send + Sync>;

/// A message that may be a provider's account command, such as Antigravity's `/logout`.
pub struct PromptCommand {
    pub instance_id: String,
    pub text: String,
    pub has_attachments: bool,
    /// A scheduled task or an agent may not sign a person out.
    pub sent_by_person: bool,
}

/// What turns ask of the provider registry, which `tern-server` runs (`tern-server-providers`).
pub trait ProviderRegistry: Send + Sync {
    /// Ends once the registry has built the instances the settings name, which a turn's
    /// adapter reads its launch from.
    fn ready(&self) -> BoxFuture<'static, ()>;

    /// Reads limits after a turn. On success, a session report since `unless_reported_since`
    /// already covers the turn. A failure on the limit always asks for another read.
    fn refresh_usage(
        &self,
        instance_id: &str,
        unless_reported_since: Option<std::time::Instant>,
    ) -> BoxFuture<'static, ()>;

    /// `tryHandlePromptCommand`: whether the message was the instance's sign-out command, which
    /// then ran. `Err` says, in words for the person, why it could not.
    fn try_handle_prompt_command(
        &self,
        command: PromptCommand,
    ) -> BoxFuture<'static, Result<bool, String>>;
}

/// What runs turns: the adapters, the sessions they hold and the commit batcher.
pub struct Turns {
    db: Arc<Database>,
    settings: Arc<Settings>,
    batcher: Arc<Batcher>,
    /// Git checkpoints (`tern-server-vcs`), run directly in Rust.
    checkpoints: Arc<crate::vcs::checkpoints::Checkpoints>,
    /// Terminal sessions (`tern-server-terminals`), run directly in Rust.
    terminals: OnceLock<Arc<TerminalManager>>,
    device_service: OnceLock<Arc<tern_server_devices::DeviceService>>,
    /// Which adapter runs each provider instance.
    adapters: OnceLock<Arc<Registry>>,
    /// The provider registry, for usage limits and account commands.
    providers: OnceLock<Arc<dyn ProviderRegistry>>,
    /// The live sessions, by session id.
    sessions: tokio::sync::Mutex<HashMap<String, Arc<Session>>>,
    /// Releases that must finish before their session ids can be reused.
    closing_sessions: Mutex<HashMap<String, tokio::sync::watch::Receiver<()>>>,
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
    /// Live provider process roots with their owning app threads. A shared
    /// root can appear more than once, including multiple sessions of one thread.
    pub async fn process_roots(
        &self,
    ) -> Vec<(String, String, tern_server_provider::adapter::ProcessRoot)> {
        self.sessions
            .lock()
            .await
            .values()
            .filter_map(|session| {
                Some((
                    session.thread_id.clone(),
                    session.driver.clone(),
                    session.runtime.process_root()?,
                ))
            })
            .collect()
    }

    pub fn new(db: Arc<Database>, settings: Arc<Settings>, viewers: Arc<Viewers>) -> Arc<Self> {
        Arc::new(Self {
            batcher: Batcher::new(db.clone(), viewers),
            db,
            settings,
            checkpoints: crate::vcs::checkpoints::Checkpoints::new(),
            terminals: OnceLock::new(),
            device_service: OnceLock::new(),
            adapters: OnceLock::new(),
            providers: OnceLock::new(),
            sessions: tokio::sync::Mutex::default(),
            closing_sessions: Mutex::default(),
            routes: Arc::default(),
            run_effects: OnceLock::new(),
            commands: OnceLock::new(),
            continuations: OnceLock::new(),
            idle_timeout: Mutex::new(None),
            suggestions: tokio::sync::watch::Sender::new(Vec::new()),
            mcp: crate::mcp::Mcp::new(),
        })
    }

    /// Hands the provider registry over, which `tern-server` runs.
    pub fn attach_providers(&self, providers: Arc<dyn ProviderRegistry>) {
        let _ = self.providers.set(providers);
    }

    pub(crate) fn providers(&self) -> Option<&Arc<dyn ProviderRegistry>> {
        self.providers.get()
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

    /// Hands the terminal manager over, which `Own` constructs.
    pub fn attach_terminals(&self, terminals: Arc<TerminalManager>) {
        let _ = self.terminals.set(terminals);
    }

    /// Hands over the device service when own mode enables its Rust path.
    pub fn attach_device_service(&self, devices: Arc<tern_server_devices::DeviceService>) {
        let _ = self.device_service.set(devices);
    }

    pub(crate) fn track_agent(&self) -> Option<AgentGuard> {
        self.terminals.get().map(|t| t.ports().track_agent())
    }

    /// Runs a project's setup or settle script in a thread terminal.
    pub(crate) async fn run_script(&self, input: RunScriptInput) -> Result<Value, String> {
        let Some(terminals) = self.terminals.get() else {
            return Ok(json!({ "status": "no-script" }));
        };
        scripts::run_script(terminals, &self.settings, input).await
    }

    /// Runs turns on the adapters `adapters` routes each instance to, and routes what their
    /// sessions report (`events`) to the sessions. An adapter that exits ends every session it
    /// held.
    pub fn attach(
        self: &Arc<Self>,
        adapters: Arc<Registry>,
        mut events: mpsc::Receiver<SessionEvent>,
    ) {
        if self.adapters.set(adapters).is_err() {
            return;
        }
        let turns = Arc::downgrade(self);
        tokio::spawn(async move {
            while let Some(event) = events.recv().await {
                let Some(turns) = turns.upgrade() else { return };
                match event {
                    SessionEvent::Exited { adapter } => turns.adapter_exited(adapter).await,
                    event => turns.route(event).await,
                }
            }
        });
    }

    /// An adapter exited: the sessions it held ended.
    async fn adapter_exited(&self, adapter: &str) {
        tracing::warn!(adapter, "a provider adapter exited; its sessions ended");
        for session in self.sessions.lock().await.values() {
            if session.runtime.adapter() == adapter {
                session
                    .lost
                    .store(true, std::sync::atomic::Ordering::SeqCst);
            }
        }
        let hubs: Vec<Arc<Hub>> = self.routes().map_or_else(
            |_| Vec::new(),
            |mut routes| {
                let gone: Vec<String> = routes
                    .iter()
                    .filter(|(_, hub)| hub.adapter == adapter)
                    .map(|(id, _)| id.clone())
                    .collect();
                gone.iter().filter_map(|id| routes.remove(id)).collect()
            },
        );
        for hub in hubs {
            hub.close();
        }
        let ended: HashMap<String, Arc<Session>> = {
            let mut sessions = self.sessions.lock().await;
            let (ended, kept) = std::mem::take(&mut *sessions)
                .into_iter()
                .partition(|(_, session)| session.runtime.adapter() == adapter);
            *sessions = kept;
            ended
        };
        self.end_sessions(ended).await;
    }

    async fn route(&self, event: SessionEvent) {
        let (session_id, event) = match event {
            SessionEvent::GuardedContinuationOffer { request, guard } => {
                if let Some(handle) = self.continuations.get() {
                    handle(&request, guard);
                }
                return;
            }
            SessionEvent::Exited { .. } => return,
            SessionEvent::Ended { session_id, error } => {
                if let Some(error) = error {
                    tracing::warn!(session = session_id, %error, "a provider session failed");
                }
                if let Some(session) = self.live_session(&session_id).await {
                    session
                        .lost
                        .store(true, std::sync::atomic::Ordering::SeqCst);
                }
                self.unroute(&session_id);
                self.sessions
                    .lock()
                    .await
                    .retain(|_, session| session.id != session_id);
                return;
            }
            SessionEvent::Event { session_id, event } => (session_id, event),
        };
        let session_id = session_id.as_str();
        // The session's pump keeps suggestions out of the run, as upstream's does.
        if event["type"] == "prompt_suggestion.updated" {
            self.suggest(&event);
            return;
        }
        let hub = {
            let Ok(routes) = self.routes() else {
                return;
            };
            routes.get(session_id).cloned()
        };
        let Some(hub) = hub else { return };
        // The session's own record and what belongs to no turn are written here; runs never take
        // them.
        if event["type"] == "provider_session.updated" {
            self.persist_session_update(session_id, &event).await;
        }
        if let Some(thread_id) = session_scoped_thread(&event) {
            self.ingest_session_scoped(session_id, &thread_id, &event)
                .await;
            return;
        }
        hub.publish(&event);
    }

    pub(super) fn routes(
        &self,
    ) -> Result<std::sync::MutexGuard<'_, HashMap<String, Arc<Hub>>>, String> {
        self.routes.lock().map_err(|poisoned| {
            let hubs = std::mem::take(&mut *poisoned.into_inner());
            let message =
                "The provider event routes are poisoned. Restart the server before retrying.";
            if !hubs.is_empty() {
                tracing::error!("{message}");
            }
            for hub in hubs.into_values() {
                hub.close();
            }
            message.to_owned()
        })
    }

    /// Stops routing a session's events, which ends every run's subscription to them.
    pub(super) fn unroute(&self, session_id: &str) {
        if let Ok(mut routes) = self.routes()
            && let Some(hub) = routes.remove(session_id)
        {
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
        {
            let Ok(mut reported) = session.provider_session.lock() else {
                tracing::error!(
                    session = session_id,
                    "the provider session report is poisoned"
                );
                return;
            };
            *reported = payload.clone();
        }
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
                    event_command_id: None,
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
                        event_command_id: None,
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
        checkpoint::capture(&self.db, &self.checkpoints, thread_id, run_id, scope_id)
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

    /// Whether the adapters are attached, which they are once the provider registry started.
    pub(crate) fn adapters_attached(&self) -> bool {
        self.adapters.get().is_some()
    }

    /// The adapter that runs the instance: its driver's row of the registry, once the adapters
    /// are attached.
    pub(crate) fn adapter(&self, instance_id: &str) -> Option<Arc<dyn ProviderAdapter>> {
        let adapters = self.adapters.get()?;
        let settings = self.settings.current();
        let driver = settings["providerInstances"][instance_id]["driver"]
            .as_str()
            .or_else(|| {
                DEFAULT_INSTANCE_DRIVERS
                    .contains(&instance_id)
                    .then_some(instance_id)
            });
        Some(adapters.adapter(driver))
    }

    /// `getCapabilities` of the instance's adapter.
    pub(crate) async fn capabilities(&self, instance_id: &str) -> Result<Value, AdapterError> {
        let adapter = self.adapter(instance_id).ok_or_else(not_attached)?;
        adapter.capabilities(instance_id).await
    }

    /// `planSelectionTransition` of the instance's adapter.
    pub(crate) async fn plan_selection_transition(
        &self,
        instance_id: &str,
        input: Value,
    ) -> Result<Value, AdapterError> {
        let adapter = self.adapter(instance_id).ok_or_else(not_attached)?;
        adapter.plan_selection_transition(instance_id, input).await
    }

    /// Stops every terminal of the thread and deletes their history
    /// (`ResourceCleanupService.cleanupTerminals`).
    pub(crate) async fn close_terminals(&self, thread_id: &str) -> Result<(), String> {
        let Some(terminals) = self.terminals.get() else {
            return Ok(());
        };
        terminals
            .close(CloseInput {
                thread_id: thread_id.to_owned(),
                terminal_id: None,
                delete_history: true,
            })
            .await
            .map_err(|error| error.message())
    }

    /// Closes the thread's device sessions, so other threads can claim the devices
    /// (`ResourceCleanupService.cleanupDevices`).
    pub(crate) async fn close_devices(&self, thread_id: &str) -> Result<(), String> {
        if let Some(devices) = self.device_service.get() {
            devices
                .close_thread(thread_id)
                .await
                .map_err(|error| error.to_string())
        } else {
            Ok(())
        }
    }

    /// Whether a terminal of the thread still runs a program (`hasActiveSubprocess`).
    pub(crate) async fn has_active_terminal(&self, thread_id: &str) -> bool {
        let Some(terminals) = self.terminals.get() else {
            return false;
        };
        terminals.has_active_subprocess(thread_id).await
    }

    /// The settings as they are now.
    pub(crate) fn settings(&self) -> Value {
        self.settings.current()
    }

    /// Receives updated settings snapshots when settings change.
    pub(crate) fn subscribe_settings(&self) -> tokio::sync::broadcast::Receiver<Value> {
        self.settings.subscribe()
    }

    /// What a settled thread's terminals do (`TerminalManager.closeOnSettle`).
    pub(crate) async fn settle_terminals(&self, thread_id: &str) {
        if let Some(terminals) = self.terminals.get() {
            terminals.close_on_settle(thread_id).await;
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

/// Why there is no adapter to ask: none is attached.
fn not_attached() -> AdapterError {
    AdapterError::Unavailable(NOT_ATTACHED.to_owned())
}

/// What a turn asked before the provider registry started reads.
pub(crate) const NOT_ATTACHED: &str =
    "tern-server has not started its providers yet. Try again in a moment.";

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
        let Some(adapters) = self.adapters.get() else {
            return Err("a turn before the providers started (try again in a moment)".into());
        };
        let settings = self.settings.current();
        let instance = &settings["providerInstances"][instance_id];
        if instance["enabled"] == false {
            return Err(format!("a turn on the disabled provider {instance_id}"));
        }
        let driver = match instance["driver"].as_str() {
            Some(driver) => driver,
            // Each built-in driver tern runs but the ACP registry has an instance named after it
            // that the settings need not list (`deriveProviderInstanceConfigMap`).
            None if DEFAULT_INSTANCE_DRIVERS.contains(&instance_id) => instance_id,
            None => {
                return Err(format!(
                    "a turn on {instance_id}, which the settings do not list"
                ));
            }
        };
        if !adapters.runs(driver) {
            return Err(format!(
                "a turn on {instance_id} ({driver} is a provider tern does not run; choose another provider for this thread)"
            ));
        }
        Ok(driver.to_owned())
    }
}

/// The built-in drivers tern runs that have a default instance, whose id is the driver's
/// (`BUILT_IN_DRIVERS` in `provider/builtInDrivers.ts`, `defaultInstanceIdForDriver`).
pub(crate) const DEFAULT_INSTANCE_DRIVERS: [&str; 3] = ["codex", "claudeAgent", "antigravity"];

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
