//! One Claude session: what `makeClaudeAdapterV2`'s `openSession` builds and the
//! `ProviderAdapterV2SessionRuntime` it returns.
//!
//! - [`state`]: what the session keeps, under one lock.
//! - [`threads`]: `ensureThread`, `resumeThread` and the thread reads.
//! - [`turn`]: a turn's start on the live query, opened or reused, and its Stop.
//! - [`live`]: the live query's frames, read in order, and what the SDK asks of the session.
//! - [`echo`]: which frames are the turn's, held until Claude echoes the prompt.
//! - [`messages`]: a frame on the turn: text, thinking, usage and the result.
//! - [`prompt`]: what a turn or a steer sends: its text, files, skill and app notes.
//! - [`steer`]: steering the running turn.
//! - [`text`]: the streamed text, sent in batches.
//! - [`tools`]: the turn's tool calls, started, settled and ended.
//! - [`requests`]: what Claude asks of the person (approvals, questions, MCP forms and the
//!   resume dialog) and the hooks it runs, and the answers.
//! - [`plans`]: the plans a turn shows.
//! - [`subagents`]: the subagents Claude starts, each with its child thread.
//! - [`wakes`]: background work, and what Claude does on its own once it finishes.
//! - [`system`]: what Claude Code says beside the reply: compaction, notices, retries, MCP
//!   sign-ins and the goal, and the stalls tern stops.
//! - [`finalize`]: a turn's end.
//! - [`operations`]: a model or title change on the running query, compaction, an MCP
//!   server's sign-in, rollback and fork.
//! - [`runtime`]: the session as the server holds it, each operation run on the [`Session`].
//!
//! Events are sent while the lock is held, so they leave in the order the state changed; a task
//! forwards them to the server's sink. Operations that change the session take the transition
//! permit and never hold the lock across an await.

mod echo;
mod finalize;
mod live;
mod messages;
mod operations;
mod plans;
mod prompt;
mod requests;
mod runtime;
pub(crate) mod state;
mod steer;
mod subagents;
mod system;
mod text;
mod threads;
mod tools;
mod turn;
mod wakes;

#[cfg(test)]
mod background_tests;
#[cfg(test)]
mod operation_tests;
#[cfg(test)]
mod prompt_tests;
#[cfg(test)]
mod request_tests;
#[cfg(test)]
mod steer_tests;
#[cfg(test)]
mod subagent_tests;
#[cfg(test)]
mod system_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tool_tests;
#[cfg(test)]
mod turn_tests;
#[cfg(test)]
mod wake_tests;

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

use serde_json::{Map, Value, json};
use tern_server_provider::event::{OfferGuard, ProviderEvent, SessionEvent};
use tern_server_provider::runtime_requests::RuntimeRequests;
use tern_server_provider::{EventSink, schema};
use tokio::sync::mpsc;

pub(crate) use runtime::ClaudeSessionRuntime;
pub(crate) use state::State;

use super::capabilities::claude_provider_capabilities;
use super::host::ClaudeHost;
use super::instance::{DRIVER, Instance};
use super::shared::Shared;

/// What the session sends the server, in order.
enum Outgoing {
    Event(Value),
    Offer(Value, OfferGuard),
}

/// One session.
pub(crate) struct Session {
    /// The instance as the session last took it: at its open, then again
    /// at each turn's start ([`Session::adopt_instance_home`]).
    instance: Mutex<Arc<Instance>>,
    pub provider_session_id: String,
    /// The open input (`ProviderAdapterV2OpenSessionInput`).
    pub input: Value,
    pub host: Arc<dyn ClaudeHost>,
    /// What the adapter keeps for the instance across its sessions.
    pub shared: Arc<Shared>,
    /// `providerSession`, as opened.
    pub provider_session: Map<String, Value>,
    state: Mutex<State>,
    /// `runtimeTransitionPermit`.
    pub transition: tokio::sync::Mutex<()>,
    events: mpsc::UnboundedSender<Outgoing>,
    /// The requests Claude waits on, until the person answers.
    pub requests: RuntimeRequests,
    /// The plan last shown of each kind, by thread (`latestPlanByKind`).
    plans: Mutex<HashMap<String, Map<String, Value>>>,
    /// The user's MCP servers and skill switches for the thread, as the session opened.
    pub mcp_tools: McpTools,
    /// The session itself, for the tasks it starts.
    this: Weak<Session>,
}

/// The user's MCP servers and skill switches the server resolved for the thread
/// (`McpProviderSessionConfig.tools`).
#[derive(Debug, Clone, Default)]
pub(crate) struct McpTools {
    /// `ResolvedMcpServer`s: each `{name, transport}`, secrets in place.
    pub servers: Vec<Value>,
    /// Skills the person turned off.
    pub disabled_skills: Vec<String>,
}

impl McpTools {
    /// The `tools` of the open input's `mcpSession`.
    pub(crate) fn from_session(session: &Value) -> Self {
        let tools = &session["tools"];
        Self {
            servers: tools["servers"].as_array().cloned().unwrap_or_default(),
            disabled_skills: tools["disabledSkills"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect(),
        }
    }
}

impl Session {
    pub(crate) fn new(
        instance: Arc<Instance>,
        input: Value,
        host: Arc<dyn ClaudeHost>,
        shared: Arc<Shared>,
        sink: EventSink,
        mcp_tools: McpTools,
    ) -> Arc<Self> {
        let provider_session_id = input["providerSessionId"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let (events, mut pending) = mpsc::unbounded_channel::<Outgoing>();
        let session_id = provider_session_id.clone();
        tokio::spawn(async move {
            while let Some(outgoing) = pending.recv().await {
                let event = match outgoing {
                    Outgoing::Event(event) => SessionEvent::Event {
                        session_id: session_id.clone(),
                        event,
                    },
                    Outgoing::Offer(request, guard) => {
                        SessionEvent::GuardedContinuationOffer { request, guard }
                    }
                };
                if sink.send(event).await.is_err() {
                    return;
                }
            }
        });
        let provider_session = provider_session(&instance, &provider_session_id, &input);
        Arc::new_cyclic(|this| Self {
            instance: Mutex::new(instance),
            provider_session_id,
            input,
            host,
            shared,
            provider_session,
            state: Mutex::new(State::default()),
            transition: tokio::sync::Mutex::new(()),
            events,
            requests: RuntimeRequests::new(DRIVER),
            plans: Mutex::default(),
            mcp_tools,
            this: this.clone(),
        })
    }

    pub(crate) fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The instance the session runs Claude Code as.
    pub(crate) fn instance(&self) -> Arc<Instance> {
        self.instance
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Takes the instance's settings again when Claude Code's home in them
    /// changed, as switching Claude accounts changes it, so the session's
    /// next turn runs in the new home: the turn that ran finished where it
    /// started. Returns whether it changed, which needs a new query there.
    pub(crate) fn adopt_instance_home(&self) -> bool {
        let Some(fresh) = self.moved_instance() else {
            return false;
        };
        tracing::info!(
            instance = %fresh.instance_id,
            "Claude Code's home changed; the next turn runs in it"
        );
        *self.instance.lock().unwrap_or_else(PoisonError::into_inner) = Arc::new(fresh);
        true
    }

    /// The instance as its settings have it now, when Claude Code's home in them is another than
    /// the session runs in: what the session still reports is the home's it left.
    pub(crate) fn moved_instance(&self) -> Option<Instance> {
        let current = self.instance();
        let entry = self.host.instance(&current.instance_id)?;
        let fresh =
            super::instance::resolve(&current.instance_id, &entry, &self.host.environment())?;
        let home = |instance: &Instance| {
            (
                instance.claude_home.clone(),
                instance.environment.get("CLAUDE_CONFIG_DIR").cloned(),
            )
        };
        (home(&fresh) != home(&current)).then_some(fresh)
    }

    /// Holds Claude's home while Claude works in it, so no account's probe runs beside it: a
    /// turn, a subagent it left in the background, and what Claude does on its own after it.
    /// Called wherever one of them starts or ends.
    pub(crate) fn hold_home(&self, state: &mut State) {
        let works = state.active_turn.is_some() || (state.live.is_some() && state.wakes.working());
        if !works {
            state.home = None;
            return;
        }
        let home = self.instance().claude_home.clone();
        if !state.home.as_ref().is_some_and(|hold| hold.is_in(&home)) {
            state.home = Some(self.host.homes().turn(&home));
        }
    }

    /// The session's folder: the open input's, or the server's own.
    pub(crate) fn cwd(&self) -> String {
        session_cwd(&self.input)
    }

    /// Sends `event`. Callers hold the state lock, so events leave in order.
    pub(crate) fn emit(&self, mut event: ProviderEvent) {
        // A provider turn goes out in its schema's order, as the bridge's encoding writes it.
        if let ProviderEvent::ProviderTurnUpdated { provider_turn, .. } = &mut event {
            *provider_turn = schema::provider_turn(provider_turn);
        }
        let _ = self.events.send(Outgoing::Event(event.encode()));
    }

    /// `reportStartupPhase`: the start-up step the person waits on, `None` for the default. With
    /// none asked, a session whose next turn opens a CLI shows `launch`.
    pub(crate) fn report_startup_phase(&self, state: &mut State, requested: Option<&str>) {
        // An open turn, one being stopped too, never shows `launch`.
        let next_turn_launches =
            state.active_turn.is_none() && state.live.as_ref().is_none_or(|live| live.stopping);
        let phase = requested
            .or(next_turn_launches.then_some("launch"))
            .map(str::to_owned);
        if phase == state.startup_phase {
            return;
        }
        state.startup_phase = phase.clone();
        let mut session = self.provider_session.clone();
        if let Some(phase) = phase {
            session.insert("startupPhase".into(), json!(phase));
        }
        session.insert("updatedAt".into(), json!(now()));
        self.emit(ProviderEvent::ProviderSessionUpdated {
            driver: DRIVER.into(),
            provider_session: schema::provider_session(&session),
        });
    }

    /// `reportCliGone`: once a turn or its query ended, a session showing no step shows
    /// `launch` if its next turn opens a CLI. A step a replacement CLI's open reports stays.
    pub(crate) fn report_cli_gone(&self, state: &mut State) {
        if state.startup_phase.is_none() {
            self.report_startup_phase(state, None);
        }
    }

    /// Offers the server a continuation run, in order with the events.
    pub(crate) fn offer(&self, request: Value, guard: OfferGuard) {
        let _ = self.events.send(Outgoing::Offer(request, guard));
    }

    /// Closes the session: its query closes and its events end.
    pub(crate) async fn close(&self) {
        let _permit = self.transition.lock().await;
        let control = {
            let mut state = self.lock();
            state.closed = true;
            state.pending_requests.clear();
            state.live.as_mut().map(|live| {
                live.stopping = true;
                live.control.clone()
            })
        };
        // What Claude still asks is cancelled, and its cards with it.
        self.requests.cancel_all();
        if let Some(control) = control {
            let _ = control.close(false).await;
        }
    }
}

/// `DateTime.now`, as the bridge encodes it.
pub(crate) fn now() -> String {
    tern_server_wire::time::format_iso(jiff::Timestamp::now())
}

/// The open input's folder, or the server's own (`input.cwd ?? process.cwd()`).
fn session_cwd(input: &Value) -> String {
    input["runtimePolicy"]["cwd"]
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| {
            std::env::current_dir()
                .map(|dir| dir.display().to_string())
                .unwrap_or_default()
        })
}

/// `providerSession`, as the schema orders it.
fn provider_session(
    instance: &Instance,
    provider_session_id: &str,
    input: &Value,
) -> Map<String, Value> {
    let now = now();
    schema::provider_session(&schema::object(json!({
        "id": provider_session_id,
        "driver": DRIVER,
        "providerInstanceId": instance.instance_id,
        "status": "ready",
        "cwd": session_cwd(input),
        "model": input["modelSelection"]["model"],
        "capabilities": claude_provider_capabilities(),
        "createdAt": now,
        "updatedAt": now,
        "lastError": null,
    })))
}
