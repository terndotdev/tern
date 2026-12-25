//! What adapters report: `ProviderAdapterV2Event`, and the envelope that carries it to the
//! server with the session it belongs to.
//!
//! The server ingests events as JSON encoded with upstream's schema
//! (`tern-server-threads`'s `turns::ingest`), which is what the bridge sends. An adapter in
//! Rust builds a [`ProviderEvent`] and sends its [`ProviderEvent::encode`]d form, so it is
//! ingested as the bridge's is. Entities (`turnItem`, `node`, `runtimeRequest`, ...) stay JSON
//! objects encoded as `OrchestrationV2*`.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// What an adapter reports to the server.
#[derive(Debug, Clone, PartialEq)]
pub enum SessionEvent {
    /// A session's event, encoded as `ProviderAdapterV2Event`.
    Event { session_id: String, event: Value },
    /// A session's events ended. `error` is the failure that ended them, when one did.
    Ended {
        session_id: String,
        error: Option<Value>,
    },
    /// An adapter in Rust offers to continue a thread, and keeps the offer's callbacks itself:
    /// `request` is `ProviderContinuationRequest` without them.
    GuardedContinuationOffer { request: Value, guard: OfferGuard },
    /// The adapter's runtime exited: every session it held ended with it.
    Exited { adapter: &'static str },
}

/// What a dispatch the server runs for a guarded offer returns: whether it went through.
pub type Dispatch = futures_util::future::BoxFuture<'static, Result<(), String>>;

/// `ProviderContinuationRequest`'s callbacks, which a Rust adapter keeps for an offer.
pub trait ContinuationGuard: Send + Sync {
    /// `clearIfCurrent`: the offer is dropped, so the adapter may offer again.
    fn clear_if_current(&self);

    /// `dispatchIfCurrent`: runs `dispatch` only while the offer is still the adapter's
    /// current one; `None` when it did not run.
    fn dispatch_if_current(
        &self,
        dispatch: Dispatch,
    ) -> futures_util::future::BoxFuture<'static, Option<Result<(), String>>>;

    /// `onRunEndedWithoutStarting`: the run the dispatch made ended before it started, such as a
    /// queued wake the user cancelled, so nothing will show what the offer holds. An adapter
    /// that does not wait for its run has nothing to do.
    fn run_ended_without_starting(&self) {}
}

/// A guarded offer's callbacks, as [`SessionEvent`] carries them.
#[derive(Clone)]
pub struct OfferGuard(pub std::sync::Arc<dyn ContinuationGuard>);

impl std::fmt::Debug for OfferGuard {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("OfferGuard")
    }
}

impl PartialEq for OfferGuard {
    fn eq(&self, other: &Self) -> bool {
        std::sync::Arc::ptr_eq(&self.0, &other.0)
    }
}

/// Where an adapter sends what it reports.
pub type EventSink = tokio::sync::mpsc::Sender<SessionEvent>;

/// An object as upstream encodes the entity.
pub type Entity = Map<String, Value>;

/// `ProviderAdapterV2Event`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum ProviderEvent {
    #[serde(rename = "app_thread.created", rename_all = "camelCase")]
    AppThreadCreated {
        driver: String,
        app_thread: Entity,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        create_only: Option<bool>,
    },
    #[serde(rename = "provider_session.updated", rename_all = "camelCase")]
    ProviderSessionUpdated {
        driver: String,
        provider_session: Entity,
    },
    #[serde(rename = "provider_thread.updated", rename_all = "camelCase")]
    ProviderThreadUpdated {
        driver: String,
        provider_thread: Entity,
        /// Work remaining at this point in the stream, native continuations included.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pending_background_work: Option<bool>,
        /// Stored before a run subscribes.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_scoped: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        retained_native_turn_ids: Option<Vec<String>>,
    },
    /// The agent changed selected options itself; each change applies only where the thread
    /// still holds `from`.
    #[serde(rename = "thread_model_selection.updated", rename_all = "camelCase")]
    ThreadModelSelectionUpdated {
        driver: String,
        thread_id: String,
        instance_id: String,
        changes: Vec<SelectionChange>,
    },
    #[serde(rename = "provider_turn.updated", rename_all = "camelCase")]
    ProviderTurnUpdated {
        driver: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        thread_id: Option<String>,
        provider_turn: Entity,
        /// Questions kept open after the turn ends; the rest of its questions are dismissed.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        retained_runtime_request_ids: Option<Vec<String>>,
    },
    #[serde(rename = "node.updated")]
    NodeUpdated { driver: String, node: Entity },
    #[serde(rename = "subagent.updated")]
    SubagentUpdated { driver: String, subagent: Entity },
    #[serde(rename = "message.updated")]
    MessageUpdated { driver: String, message: Entity },
    #[serde(rename = "turn_item.updated", rename_all = "camelCase")]
    TurnItemUpdated {
        driver: String,
        turn_item: Entity,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_scoped: Option<bool>,
    },
    /// A steer the provider queued: `pending` until the agent reads it, `cancelled` if dropped.
    #[serde(rename = "steer.updated", rename_all = "camelCase")]
    SteerUpdated {
        driver: String,
        thread_id: String,
        run_id: String,
        message_id: String,
        status: String,
    },
    #[serde(rename = "background_work.updated", rename_all = "camelCase")]
    BackgroundWorkUpdated {
        driver: String,
        provider_turn_id: String,
        pending: bool,
    },
    /// The process exited under a live session before this work reported back.
    #[serde(rename = "background_work.lost", rename_all = "camelCase")]
    BackgroundWorkLost {
        driver: String,
        thread_id: String,
        provider_thread_id: String,
        tasks: Vec<Entity>,
    },
    /// Not stored: only clients showing the row get it.
    #[serde(rename = "command_output.delta", rename_all = "camelCase")]
    CommandOutputDelta {
        driver: String,
        thread_id: String,
        item_id: String,
        chunk: String,
    },
    /// Not stored: the predicted next prompt, after the run's root terminal.
    #[serde(rename = "prompt_suggestion.updated", rename_all = "camelCase")]
    PromptSuggestionUpdated {
        driver: String,
        thread_id: String,
        run_id: String,
        text: String,
    },
    #[serde(rename = "runtime_request.updated", rename_all = "camelCase")]
    RuntimeRequestUpdated {
        driver: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        thread_id: Option<String>,
        runtime_request: Entity,
    },
    #[serde(rename = "plan.updated")]
    PlanUpdated { driver: String, plan: Entity },
    /// The turn ended.
    #[serde(rename = "turn.terminal")]
    TurnTerminal(Box<TurnTerminal>),
}

/// `turn.terminal`: `completed`, `interrupted` or `cancelled` with no failure, or `failed` with
/// one, the ordinal of its row and the retry it may get.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnTerminal {
    pub driver: String,
    pub provider_thread_id: String,
    pub provider_turn_id: String,
    pub run_ordinal: u64,
    pub status: String,
    pub failure: Option<Entity>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure_item_ordinal: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure_item_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry: Option<Entity>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_started_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// `reusable` or `broken`.
    pub thread_disposition: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_dropped: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub child_turns_continue: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retained_runtime_request_ids: Option<Vec<String>>,
}

/// One option the agent changed (`thread_model_selection.updated`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SelectionChange {
    pub id: String,
    pub from: String,
    pub to: String,
}

impl ProviderEvent {
    /// The event as the server ingests it.
    pub fn encode(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }
}
