//! What a thread command decides: the events and effects to commit (`Plan`), or why upstream
//! refuses it (`Refusal`), as `tern-server-threads`' `decide` returns them, ported from
//! `Orchestrator.ts`.

use serde_json::{Map, Value};

/// An event to append, with the thread row it leaves.
#[derive(Debug, Clone, Default)]
pub struct Event {
    pub kind: &'static str,
    pub thread_id: String,
    pub provider_instance_id: Option<String>,
    pub occurred_at: String,
    pub payload: Map<String, Value>,
    /// The envelope's run, node and driver, which the row's metadata records.
    pub run_id: Option<String>,
    pub node_id: Option<String>,
    pub driver: Option<String>,
    /// For a thread event, the thread's projected payload after it; other events project
    /// themselves (`turns::write`).
    pub thread: Option<Map<String, Value>>,
    /// Payload keys upstream's decider sets to `undefined`, such as `lastSnoozeWakeAt:
    /// thread.lastSnoozeWakeAt` on a thread without one. Storage drops them, but the event a
    /// live subscription gets is the decider's object, whose wire encoding writes them as `null`.
    pub undefined: Vec<&'static str>,
}

/// A pending effect (`PendingOrchestrationEffectV2`).
#[derive(Debug, Clone)]
pub struct Effect {
    pub id: String,
    pub request: Value,
}

#[derive(Debug, Default)]
pub struct Plan {
    pub events: Vec<Event>,
    pub effects: Vec<Effect>,
    /// `cancelUnsettledEffects`: the effect types to cancel and why.
    pub cancel_unsettled: Option<(&'static [&'static str], String)>,
    /// What the command does to the side chats it takes with it, after its own events.
    pub cascade: Vec<Cascade>,
    /// Events written last, whose ids name no command (`makeSystemEvent`): the marker a
    /// delegated task's cancel commits with the child's Stop.
    pub system: Vec<Event>,
}

/// The command an event of the server's own (`makeSystemEvent`) is named for: none.
pub const SYSTEM_EVENT: &str = "";

impl Plan {
    /// Whether the command changes nothing of its thread, as a visit that finds everything read: its
    /// receipt still records it, with nothing committed under it.
    pub fn changes_nothing(&self) -> bool {
        self.events.is_empty() && self.effects.is_empty()
    }

    /// The events in the order they are written, each with the command it is named for when that is
    /// not the plan's own: the side chats' follow the command's own events, each named for the
    /// command upstream derives for its thread, and the server's own come last.
    pub fn written(&self) -> Vec<(&Event, Option<&str>)> {
        let own = self.events.iter().map(|event| (event, None));
        let side_chats = self.cascade.iter().flat_map(|cascade| {
            cascade
                .plan
                .events
                .iter()
                .map(|event| (event, Some(cascade.command_id.as_str())))
        });
        let system = self.system.iter().map(|event| (event, Some(SYSTEM_EVENT)));
        own.chain(side_chats).chain(system).collect()
    }
}

/// A side chat a delete, archive or unarchive of its parent takes with it: the plan of the
/// command upstream derives for it (`<command id>:side-chat:<thread id>`), whose events and
/// effects that command and thread name. The receipt stays the parent command's.
#[derive(Debug)]
pub struct Cascade {
    pub command_id: String,
    pub thread_id: String,
    pub plan: Plan,
}

impl Event {
    /// The event as `turns::write` stores it.
    pub fn domain(&self) -> crate::turns::domain::Domain {
        crate::turns::domain::Domain {
            kind: self.kind,
            thread_id: self.thread_id.clone(),
            run_id: self.run_id.clone(),
            node_id: self.node_id.clone(),
            driver: self.driver.clone(),
            provider_instance_id: self.provider_instance_id.clone(),
            occurred_at: self.occurred_at.clone(),
            payload: self.payload.clone(),
        }
    }
}

/// Why a command is not committed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// `OrchestratorDispatchError` with this cause.
    Dispatch(String),
    /// `ProjectionStoreThreadNotFoundError`, as `OrchestratorProjectionError` carries it.
    Missing,
    /// Own mode does not apply this yet; nothing is written.
    NotApplied(String),
    /// Another of the orchestrator's errors, by name, with its message.
    Failed { name: &'static str, message: String },
    /// One that wraps another error, its cause.
    Caused {
        name: &'static str,
        message: String,
        cause: Value,
    },
}

/// What own mode does not apply yet, with why or the PR that ports it.
pub fn not_applied(what: &str, why: &str) -> Refusal {
    Refusal::NotApplied(format!("{what} ({why})"))
}

/// What own mode does not apply yet.
pub fn not_applied_yet(what: &str) -> Refusal {
    Refusal::NotApplied(what.to_owned())
}
