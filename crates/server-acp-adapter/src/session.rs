//! One generic ACP session: what `makeAcpAdapterV2`'s `openSession` builds and the
//! `ProviderAdapterV2SessionRuntime` it returns.
//!
//! - [`state`]: what the session keeps, under one lock.
//! - [`open`]: starting the agent, `activateSession` and `configureSession`.
//! - [`turn`]: a turn's start (`startTurn`).
//! - [`model_restart`]: a new agent for a model the running one does not know yet.
//! - [`prompt`]: the prompt a turn sends (`resolvePromptParts`).
//! - [`follow`]: the prompt's answer (`followPrompt`).
//! - [`finalize`]: `finalizeTurn` and the items a turn's end settles.
//! - [`watchdog`]: a prompt the agent went silent on, and what it really ended as.
//! - [`wakes`]: what the agent says between turns, and the continuation runs it is offered.
//! - [`deferred`]: a turn its prompt left with work running, completed once things are quiet.
//! - [`text`]: the turn's text streams.
//! - [`tools`]: tool calls and notices (`emitTool`, `emitNotice`).
//! - [`plans`]: the agent's plans (`emitPlan`).
//! - [`updates`]: `handleSessionUpdate` and the loaded history.
//! - [`requests`]: approvals and questions.
//! - [`answers`]: their answers, and the requests a Stop cancels.
//! - [`handler`]: what the agent's runtime calls back.
//! - [`subagents`]: subagents the agent starts, for flavors that report them.
//! - [`threads`]: the thread operations, Stop and close.
//! - [`replace`]: a new agent for the session, rollback and fork.
//! - [`runtime`]: the session as the server holds it, each operation run on the [`Session`].
//!
//! Events are sent while the lock is held, so they leave in the order the state changed; a task
//! forwards them to the server's sink. Operations that change the runtime take the transition
//! permit (`runtimeTransitionPermit`) and never hold the lock across an await.

mod answers;
mod configure;
mod deferred;
mod finalize;
mod follow;
mod handler;
mod model_restart;
pub(crate) mod open;
mod plans;
mod prompt;
mod reads;
mod replace;
mod requests;
mod retry;
mod runtime;
mod silence;
pub(crate) mod state;
mod steer;
mod subagents;
mod text;
mod threads;
mod tools;
mod turn;
mod updates;
mod wakes;
mod watchdog;

pub(crate) use follow::with_usage_limit;

#[cfg(test)]
mod tests;

#[cfg(test)]
mod open_tests;

#[cfg(test)]
mod replace_tests;

#[cfg(test)]
mod subagent_tests;

#[cfg(test)]
mod deferred_tests;

#[cfg(test)]
mod wake_tests;

#[cfg(test)]
mod watchdog_tests;

#[cfg(test)]
mod silence_tests;

#[cfg(test)]
mod model_restart_tests;

#[cfg(test)]
mod model_restart_program_tests;

#[cfg(test)]
mod hook_tests;

#[cfg(test)]
mod request_hook_tests;

#[cfg(test)]
mod steer_tests;

#[cfg(test)]
mod antigravity_tests;

use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak};

use serde_json::{Map, Value, json};
use tern_server_acp_core::flavor::{Flavor, LocalInstance};
use tern_server_provider::event::{OfferGuard, ProviderEvent, SessionEvent};
use tern_server_provider::{EventSink, ids};
use tern_server_wire::uri::encode_uri_component;
use tokio::sync::mpsc;

use super::AcpHost;
use super::schema;
pub(crate) use runtime::AcpSessionRuntime;
pub(crate) use state::State;

/// What the agent's `initialize` and its session told about it, once it opened.
#[derive(Debug, Clone)]
pub(crate) struct Negotiated {
    pub can_load: bool,
    pub can_resume: bool,
    /// `supportsImagePrompts`: the agent takes images in a prompt.
    pub image_prompts: bool,
    /// The agent closes sessions (`sessionCapabilities.close`).
    pub can_close: bool,
    /// `steersWithPrompt`: a prompt sent mid-turn steers it.
    pub steers: bool,
}

/// One session.
pub(crate) struct Session {
    pub instance_id: String,
    pub provider_session_id: String,
    /// The open input (`ProviderAdapterV2OpenSessionInput`).
    pub input: Value,
    pub instance: LocalInstance,
    pub host: Arc<AcpHost>,
    /// The driver's hooks (`AcpAdapterV2Flavor`).
    pub flavor: Arc<dyn Flavor>,
    /// The flavor's driver, which the session's events and ids carry.
    pub driver: &'static str,
    state: Mutex<State>,
    /// `runtimeTransitionPermit`.
    pub transition: tokio::sync::Mutex<()>,
    events: mpsc::UnboundedSender<Outgoing>,
    pub negotiated: OnceLock<Negotiated>,
    me: Weak<Session>,
}

/// What the session sends the server, in order.
enum Outgoing {
    Event(Value),
    Offer(Value, OfferGuard),
}

impl Session {
    pub(crate) fn new(
        instance_id: &str,
        input: Value,
        instance: LocalInstance,
        host: Arc<AcpHost>,
        sink: EventSink,
        state: State,
        flavor: Arc<dyn Flavor>,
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
        Arc::new_cyclic(|me| Self {
            instance_id: instance_id.to_owned(),
            provider_session_id,
            input,
            instance,
            host,
            driver: flavor.driver(),
            flavor,
            state: Mutex::new(state),
            transition: tokio::sync::Mutex::new(()),
            events,
            negotiated: OnceLock::new(),
            me: me.clone(),
        })
    }

    pub(crate) fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn arc(&self) -> Option<Arc<Self>> {
        self.me.upgrade()
    }

    pub(crate) fn thread_id(&self) -> &str {
        self.input["threadId"].as_str().unwrap_or_default()
    }

    /// Whether the agent takes a prompt mid-turn as a steer (`steersWithPrompt`).
    pub(crate) fn steers(&self) -> bool {
        self.negotiated
            .get()
            .is_some_and(|negotiated| negotiated.steers)
    }

    /// `clientPolicyContext`'s folder: the running turn's, or the latest policy's.
    pub(crate) fn policy_cwd(&self) -> Option<String> {
        let state = self.lock();
        let policy = state
            .active_turn
            .as_ref()
            .map_or(&state.latest_runtime_policy, |turn| turn.runtime_policy());
        policy["cwd"].as_str().map(str::to_owned)
    }

    pub(crate) fn cwd(&self) -> String {
        self.input["runtimePolicy"]["cwd"]
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| {
                std::env::current_dir()
                    .map(|dir| dir.display().to_string())
                    .unwrap_or_default()
            })
    }

    /// `{driver, nativeId, strength}` (`OrchestrationV2ProviderRef`).
    pub(crate) fn native_ref(&self, native_id: &str, strength: &str) -> Value {
        native_ref(self.driver, native_id, strength)
    }

    /// Sends `event`. Callers hold the state lock, so events leave in order.
    pub(crate) fn emit(&self, event: ProviderEvent) {
        let _ = self.events.send(Outgoing::Event(event.encode()));
    }

    /// Offers the server a continuation run, behind the events sent before it.
    pub(crate) fn send_offer(&self, request: Value, guard: OfferGuard) {
        let _ = self.events.send(Outgoing::Offer(request, guard));
    }

    pub(crate) fn emit_node(&self, node: &Map<String, Value>) {
        self.emit(ProviderEvent::NodeUpdated {
            driver: self.driver.into(),
            node: schema::node(node),
        });
    }

    pub(crate) fn emit_turn_item(&self, item: &Map<String, Value>) {
        self.emit(ProviderEvent::TurnItemUpdated {
            driver: self.driver.into(),
            turn_item: schema::turn_item(item),
            session_scoped: None,
        });
    }

    pub(crate) fn emit_message(&self, message: &Map<String, Value>) {
        self.emit(ProviderEvent::MessageUpdated {
            driver: self.driver.into(),
            message: message.clone(),
        });
    }

    pub(crate) fn emit_provider_thread(&self, thread: &Map<String, Value>, session_scoped: bool) {
        self.emit(ProviderEvent::ProviderThreadUpdated {
            driver: self.driver.into(),
            provider_thread: schema::ordered(thread, schema::PROVIDER_THREAD),
            pending_background_work: None,
            session_scoped: session_scoped.then_some(true),
            retained_native_turn_ids: None,
        });
    }

    pub(crate) fn emit_provider_session(&self, provider_session: &Map<String, Value>) {
        self.emit(ProviderEvent::ProviderSessionUpdated {
            driver: self.driver.into(),
            provider_session: provider_session.clone(),
        });
    }
}

/// `DateTime.now`, as the bridge encodes it.
pub(crate) fn now() -> String {
    tern_server_wire::time::format_iso(jiff::Timestamp::now())
}

/// `{driver, nativeId, strength}` (`OrchestrationV2ProviderRef`).
pub(crate) fn native_ref(driver: &str, native_id: &str, strength: &str) -> Value {
    json!({ "driver": driver, "nativeId": native_id, "strength": strength })
}

/// The ids a session derives from a native id (`providerNativeId` and the `derive` calls on it).
pub(crate) struct NativeIds<'a> {
    driver: &'static str,
    instance_id: &'a str,
    version: Option<u8>,
}

impl<'a> NativeIds<'a> {
    pub(crate) fn of(session: &'a Session, state: &State) -> Self {
        Self {
            driver: session.driver,
            instance_id: &session.instance_id,
            version: state.item_identity_version,
        }
    }

    /// `acpProviderItemNativeId`.
    pub(crate) fn native(&self, native_id: &str) -> String {
        if self.version == Some(2) {
            format!(
                "provider-instance:{}:{native_id}",
                encode_uri_component(self.instance_id)
            )
        } else {
            native_id.to_owned()
        }
    }

    pub(crate) fn node(&self, native_item_id: &str) -> String {
        ids::provider_item_node(self.driver, &self.native(native_item_id))
    }

    pub(crate) fn message(&self, native_item_id: &str) -> String {
        ids::provider_item_message(self.driver, &self.native(native_item_id))
    }

    pub(crate) fn turn_item(&self, native_item_id: &str) -> String {
        ids::provider_item(self.driver, &self.native(native_item_id))
    }

    pub(crate) fn provider_turn(&self, native_turn_id: &str) -> String {
        ids::provider_turn(self.driver, &self.native(native_turn_id))
    }
}
