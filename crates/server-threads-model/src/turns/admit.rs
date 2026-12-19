//! What `message.dispatch` checks and records on its way to a run, ported from `Orchestrator.ts`'s
//! `dispatchMessage`: whether the thread takes the message (`standing`, `Lineage::admits`), a
//! delegated wake's delivery (`completion_sender`, `open_delivery`, `completion`), how the message
//! joins a run under way (`explicit`, `steering`, `join`), the run it continues or queues behind
//! (`continued_run`, `queue_behind`), whether it wakes the thread (`automatic_wake`, `wakes`),
//! where a retried steer queues again (`retry_position`, `shifted_behind`), the provider thread it reuses
//! (`reused`, `decoded`), what it records on the thread (`visit_and_wake`, `selection_event`,
//! `retitle`), the held queue a person's message releases (`releases`), the handoffs prepared for
//! it (`PreparedSwitch`, `PreparedFork`, `PreparedImport` and the checks that match them), and the
//! sessions a provider switch or a fresh session releases (`switch_releases`, `fresh_candidates`,
//! `fresh_releases`, `detaches`).
//!
//! `tern-server-threads`' `turns::intake` reads the store in the order these refuse, hands the
//! reads in and writes what comes back.

use serde_json::{Map, Value, json};
use tern_server_projection_model::thread::Thread;
use tern_server_wire::time::iso;

use super::intake::{MAX_INPUT_CHARS, Steer};
use super::schemas;
use super::steer::Policy;
use crate::threads::decide::{detach_effect, detached_event};
use crate::threads::plan::{Effect, Event, Refusal, not_applied_yet};
use crate::threads::work::BoundSession;

/// Why a thread change is not written: its payload no longer encodes exactly.
const UNWRITABLE: &str = "a thread Rust cannot write exactly";
/// Why a provider thread is not written: its payload does not decode as one.
const UNWRITABLE_PROVIDER_THREAD: &str = "a provider thread Rust cannot write back exactly";
pub const COMPLETION_SENDER: &str =
    "Delegated completion delivery must be a server-created queued message.";
pub const COMPLETION_GONE: &str = "Delegated completion delivery is no longer dispatchable.";
pub const FRESH_OVER_FORK: &str =
    "A fresh session can't start while a fork or merge is still being applied.";
pub const FRESH_ENDS_BACKGROUND: &str = "The current session is still running background agents or commands, and a fresh session would end them. Wait for them to finish, or press Stop, then send the message again.";

/// Where the thread stands among its family: a fork or side chat, a delegated task's thread, or
/// another child.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Lineage {
    /// A side chat: a fork that follows its parent.
    pub side_chat: bool,
    /// A fork of a run, or a side chat; both take messages.
    pub run_fork: bool,
    /// The thread a task an agent delegated (`delegate_task`) runs in.
    pub delegated_child: bool,
    /// It has a parent, or was forked from something.
    pub parented: bool,
}

impl Lineage {
    /// A delegated child takes a follow-up only after intake checks the sender
    /// and the local task link under the writer.
    pub fn admits(&self, unauthorized_follow_up: bool) -> Result<(), Refusal> {
        if unauthorized_follow_up {
            return Err(Refusal::Dispatch(
                "This message cannot start a follow-up on the delegated thread.".into(),
            ));
        }
        if !self.run_fork && !self.delegated_child && self.parented {
            return Err(not_applied_yet("a message to a child thread (PR 13)"));
        }
        Ok(())
    }

    /// Whether a message to a delegated child must come from the task's owner: one to a child
    /// that has run, other than a delegated completion's wake.
    pub fn needs_owner(&self, has_runs: bool, delegated_completion: bool) -> bool {
        self.delegated_child && has_runs && !delegated_completion
    }
}

/// Whether a thread that is not a provider's own subagent takes a message at all: never when
/// it is deleted or archived, nor when it was imported from a provider's session; and where it
/// stands among its family. `delegated_task_thread` is whether its id is a delegated task's.
pub fn standing(thread: &Thread, delegated_task_thread: bool) -> Result<Lineage, Refusal> {
    if thread.deleted() || thread.archived() {
        return Err(not_applied_yet("a message to a deleted or archived thread"));
    }
    let lineage = thread.get("lineage").unwrap_or(&Value::Null);
    let side_chat = lineage["relationshipToParent"] == "fork" && lineage["sideChat"] == true;
    let run_fork = lineage["relationshipToParent"] == "fork"
        && (side_chat
            || thread
                .get("forkedFrom")
                .is_some_and(|forked| forked["type"] == "run"));
    if thread
        .text("historyOrigin")
        .is_some_and(|origin| origin != "v1_import")
    {
        return Err(not_applied_yet(
            "a message to a thread imported from a provider's session (not ported)",
        ));
    }
    Ok(Lineage {
        side_chat,
        run_fork,
        delegated_child: lineage["relationshipToParent"] == "subagent" && delegated_task_thread,
        parented: !lineage["relationshipToParent"].is_null() || thread.has("forkedFrom"),
    })
}

/// A delegated completion's wake is a queued message the server makes for an agent.
pub fn completion_sender(
    created_by: &str,
    creation_source: &str,
    queue: bool,
) -> Result<(), Refusal> {
    if created_by != "agent" || creation_source != "server" || !queue {
        return Err(Refusal::Dispatch(COMPLETION_SENDER.to_owned()));
    }
    Ok(())
}

/// The delivery of `parent_run`'s open cohort that the wake `requested` names, with its
/// generation and message; `None` when the cohort moved on. The message must also not be
/// stored yet, which the caller reads after.
pub fn open_delivery<'a>(
    parent_run: Option<&'a Map<String, Value>>,
    requested: &Value,
    message_id: &str,
) -> Option<&'a Value> {
    let cohort = parent_run
        .and_then(|run| run.get("delegatedCompletion"))
        .unwrap_or(&Value::Null);
    let delivery = &cohort["delivery"];
    (cohort["disposition"] == "open"
        && delivery.is_object()
        && delivery["generation"] == requested["generation"]
        && delivery["messageId"].as_str() == Some(message_id))
    .then_some(delivery)
}

/// The `delegatedCompletion` a wake stores for an open `delivery`, and the ids of the tasks it
/// reports, in the delivery's order.
pub fn completion(requested: &Value, delivery: &Value) -> (Value, Vec<String>) {
    let task_ids: Vec<String> = delivery["taskIds"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|id| id.as_str().map(str::to_owned))
        .collect();
    (
        json!({
            "parentRunId": requested["parentRunId"],
            "generation": delivery["generation"],
            "taskIds": task_ids,
        }),
        task_ids,
    )
}

/// A message holds at most `MAX_INPUT_CHARS` UTF-16 code units, as upstream counts them.
pub fn length(text: &str) -> Result<(), Refusal> {
    let length = text.encode_utf16().count();
    if length > MAX_INPUT_CHARS {
        return Err(Refusal::Dispatch(format!(
            "The message is {length} characters long, and a message holds at most {MAX_INPUT_CHARS}. Shorten it, then send it again."
        )));
    }
    Ok(())
}

/// Who sent a message, and how it asked to be delivered.
#[derive(Debug, Clone, Copy)]
pub struct Sender<'a> {
    pub created_by: &'a str,
    pub creation_source: &'a str,
    /// `senderThreadId`.
    pub sender_thread_id: Option<&'a str>,
    /// `explicitQueue`.
    pub explicit_queue: bool,
    /// A scheduled task sent it.
    pub scheduled: bool,
    /// It names a run to steer or restart.
    pub explicit_steer: bool,
    /// `freshContext`.
    pub fresh_context: bool,
}

impl Sender<'_> {
    /// Whether an agent sent the message from a thread through the tools (`wakeWorkStartedAt`).
    pub fn agent_sent(&self) -> bool {
        self.created_by == "agent"
            && self.creation_source == "mcp"
            && self.sender_thread_id.is_some()
    }

    /// Whether the message is a report an agent queued from another thread
    /// (`tern_thread_send(mode: "queue")`). Unlike upstream, it does not wait behind a turn that
    /// runs and can take it without stopping: that turn may be the one waiting for the report,
    /// which then waits for the turn, and only a person's Send now would part them. An agent
    /// queueing to its own thread asks for the next turn, and a scheduled prompt is its own turn
    /// by design.
    pub fn queued_report(&self, thread_id: &str) -> bool {
        self.explicit_queue
            && self.agent_sent()
            && self.sender_thread_id != Some(thread_id)
            && !self.scheduled
            && !self.explicit_steer
            && !self.fresh_context
    }

    /// A person's message from a client, which releases the held queue.
    pub fn person(&self) -> bool {
        self.created_by == "user"
            && matches!(self.creation_source, "web" | "mobile")
            && !self.scheduled
    }

    /// Whether a child's agent queues work for itself during its turn (`continuedTaskId`): an
    /// explicit queue to its own thread (`thread_id`) through the tools, for the agent it runs
    /// (`limited`), neither scheduled nor steering. It continues the run under way and starts no
    /// follow-up.
    pub fn queues_for_itself(&self, thread_id: &str, queue: bool, limited: bool) -> bool {
        self.sender_thread_id == Some(thread_id)
            && self.created_by == "agent"
            && self.creation_source == "mcp"
            && self.explicit_queue
            && queue
            && limited
            && !self.scheduled
            && !self.explicit_steer
    }
}

/// The run a message continues (`continuedTaskId`): the one a restart cut short
/// (`restart_continuation_of`), else the run under way when an agent queues for itself; neither
/// creates a follow-up.
pub fn continued_run<'a>(
    runs: &'a [Map<String, Value>],
    restart_continuation_of: Option<&str>,
    queues_for_itself: bool,
    active_run: Option<&'a Map<String, Value>>,
) -> Option<&'a Map<String, Value>> {
    if let Some(source) = restart_continuation_of {
        runs.iter().find(|run| run["id"] == source)
    } else if queues_for_itself {
        active_run
    } else {
        None
    }
}

/// Whether a message is an automatic wake, which continues work the user snoozed: a
/// notification, a delegated completion or a scheduled run.
pub fn automatic_wake(notification: bool, delegated_completion: bool, scheduled: bool) -> bool {
    notification || delegated_completion || scheduled
}

/// Whether the run a message starts wakes the thread: a restart's continuation, an automatic
/// message's notice, a delegated completion, or an agent's message from a child this thread
/// delegated a task to. `delegated_to_sender` is asked only for an agent's message when nothing
/// before it decided.
pub fn wakes<E>(
    restart_continuation: bool,
    notification: bool,
    delegated_completion: bool,
    sender: &Sender<'_>,
    delegated_to_sender: impl FnOnce() -> Result<bool, E>,
) -> Result<bool, E> {
    Ok(restart_continuation
        || notification
        || delegated_completion
        || (sender.agent_sent() && delegated_to_sender()?))
}

/// The run a message queues behind: none when it steers one, else the run under way, else, for
/// a retry of a steer the provider declined, the run it came from (`declined_source`).
pub fn queue_behind<'a>(
    steers: bool,
    runs: &'a [Map<String, Value>],
    active_run: Option<&'a Map<String, Value>>,
    declined_source: Option<&str>,
) -> Option<&'a Map<String, Value>> {
    if steers {
        return None;
    }
    active_run
        .or_else(|| declined_source.and_then(|source| runs.iter().find(|run| run["id"] == source)))
}

fn text<'a>(run: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    run.get(key).and_then(Value::as_str)
}

/// The intent a message joins a run with, and the run.
pub type Joined<'a> = (&'a str, &'a Map<String, Value>);

/// An agent's explicit `steer_active` (`false`) or `restart_active` (`true`) on the run it
/// names, when no delivery intent decides how the message joins a run: how it joins that run,
/// or `None` when the run is past steering and the message is a new turn. The client may still
/// show a running turn while its completion is projected.
pub fn explicit<'a>(
    runs: &'a [Map<String, Value>],
    delivery_intent: Option<&str>,
    explicit_steer: Option<&(bool, String)>,
) -> Result<Option<Joined<'a>>, Refusal> {
    let (None, Some((restart, target))) = (delivery_intent, explicit_steer) else {
        return Ok(None);
    };
    let Some(run) = runs
        .iter()
        .find(|run| text(run, "id") == Some(target.as_str()))
    else {
        return Err(Refusal::Dispatch(format!(
            "Target run {target} was not found."
        )));
    };
    let status = text(run, "status").unwrap_or_default();
    let late = status == "completed" || (*restart && !crate::threads::control::is_active(run));
    Ok((!late).then_some((if *restart { "restart" } else { "steer" }, run)))
}

/// `resolveMessageDispatch`: the intent and run a message joins. A delivery intent joins the
/// active run; without one, a queued report joins it as `queue`, and otherwise an agent's
/// explicit steer joins the run it names.
pub fn steering<'a>(
    delivery_intent: Option<&'a str>,
    active_run: Option<&'a Map<String, Value>>,
    queued_report: bool,
    explicit: Option<Joined<'a>>,
) -> Option<Joined<'a>> {
    match (delivery_intent, active_run) {
        (Some(intent), Some(run)) => Some((intent, run)),
        (None, Some(run)) if queued_report => Some(("queue", run)),
        _ => explicit,
    }
}

/// How a message joins the run it steers: by restarting its turn with a policy, by parking
/// until its turn starts (`steerWhenReadyRunId`), or neither, queueing behind it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Join<'a> {
    pub restart: Option<(&'a Map<String, Value>, Policy)>,
    pub park_on: Option<String>,
    pub selection_changed: bool,
}

/// What `steer`, the steer mode decided for `intent` on `run`, makes of the message. A queued
/// report only joins a turn as it runs: it never parks for a turn that has not started, nor
/// restarts one, and one the running turn cannot take now waits for its own turn, as it asked.
pub fn join<'a>(
    intent: &str,
    run: &'a Map<String, Value>,
    steer: Result<Steer, Refusal>,
) -> Result<Join<'a>, Refusal> {
    let mut join = Join::default();
    match steer {
        Ok(Steer::Queue) => {}
        Ok(Steer::Park) if intent == "queue" => {}
        Ok(Steer::Restart { policy, .. }) if intent == "queue" && policy != Policy::Active => {}
        Ok(Steer::Park) => join.park_on = text(run, "id").map(str::to_owned),
        Ok(Steer::Restart {
            selection_changed,
            policy,
        }) => {
            join.restart = Some((run, policy));
            join.selection_changed = selection_changed;
        }
        Err(_) if intent == "queue" => {}
        Err(refusal) => return Err(refusal),
    }
    Ok(join)
}

/// The provider thread `dispatched` (the conversation's, or the active one for a fresh run),
/// decoded, that the run reuses when it is on the selected `instance` and the run is not
/// fresh; and whether it is on another instance, which makes a switch.
pub fn reused(
    dispatched: Option<&Map<String, Value>>,
    instance: &str,
    fresh: bool,
) -> Result<(Option<Map<String, Value>>, bool), Refusal> {
    match dispatched {
        None => Ok((None, false)),
        Some(stored) => match schemas::provider_thread(stored) {
            Some(decoded) if decoded["providerInstanceId"].as_str() == Some(instance) => {
                Ok(((!fresh).then_some(decoded), false))
            }
            Some(_) => Ok((None, true)),
            None => Err(not_applied_yet(UNWRITABLE_PROVIDER_THREAD)),
        },
    }
}

/// A switch's target provider thread, decoded.
pub fn decoded(target: Option<&Map<String, Value>>) -> Result<Option<Map<String, Value>>, Refusal> {
    match target {
        None => Ok(None),
        Some(target) => match schemas::provider_thread(target) {
            Some(decoded) => Ok(Some(decoded)),
            None => Err(not_applied_yet(UNWRITABLE_PROVIDER_THREAD)),
        },
    }
}

/// The event that writes `thread` as it now is.
fn thread_event(
    kind: &'static str,
    thread_id: &str,
    thread: &Thread,
    provider_instance_id: Option<String>,
    at: String,
) -> Result<Event, Refusal> {
    let Ok(payload) = thread.encode() else {
        return Err(not_applied_yet(UNWRITABLE));
    };
    Ok(Event {
        kind,
        thread_id: thread_id.to_owned(),
        provider_instance_id,
        occurred_at: at,
        thread: Some(payload.clone()),
        payload,
        ..Event::default()
    })
}

/// What a message records on the thread before it runs: a first visit, offset so a completion
/// in the same millisecond is still unread, unless it is maintenance (`visits` is false); a
/// settled thread woken; and a snooze ended, unless the message is an automatic wake
/// (`automatic`: a notification, a delegated completion or a scheduled run) that continues work
/// the user snoozed. A thread kept active keeps when it was unsettled.
pub fn visit_and_wake(
    thread: &mut Thread,
    thread_id: &str,
    visits: bool,
    automatic: bool,
    now: i64,
) -> Result<Vec<Event>, Refusal> {
    let mut events = Vec::new();
    if !thread.has("lastVisitedAt") && visits {
        thread.set("lastVisitedAt", json!(iso(now - 1)));
        let instance = thread.provider_instance_id().map(str::to_owned);
        events.push(thread_event(
            "thread.metadata-updated",
            thread_id,
            thread,
            instance,
            iso(now),
        )?);
    }
    for (kind, wakes) in [
        ("thread.unsettled", thread.has("settledOverride")),
        ("thread.unsnoozed", thread.has("snoozedUntil") && !automatic),
    ] {
        if !wakes {
            continue;
        }
        if kind == "thread.unsettled" {
            let unsettled_at = if thread.settled_override() == Some("active") {
                thread.get("unsettledAt").cloned().unwrap_or(Value::Null)
            } else {
                json!(iso(now))
            };
            thread.set("settledOverride", Value::Null);
            thread.set("settledAt", Value::Null);
            thread.set("unsettledAt", unsettled_at);
        } else {
            thread.set("snoozedUntil", Value::Null);
            thread.set("snoozedAt", Value::Null);
        }
        thread.set("updatedAt", json!(iso(now)));
        let instance = thread.provider_instance_id().map(str::to_owned);
        events.push(thread_event(kind, thread_id, thread, instance, iso(now))?);
    }
    Ok(events)
}

/// `thread.model-selection-updated` for a steer that restarts a turn on a changed selection,
/// with the thread moved to it; `None` when the selection did not change.
pub fn selection_event(
    thread: &mut Thread,
    thread_id: &str,
    changed: bool,
    model_selection: &Value,
    instance: &str,
    at: &str,
) -> Result<Option<Event>, Refusal> {
    if !changed {
        return Ok(None);
    }
    thread.set("providerInstanceId", model_selection["instanceId"].clone());
    thread.set("modelSelection", model_selection.clone());
    thread.set("updatedAt", json!(at));
    thread_event(
        "thread.model-selection-updated",
        thread_id,
        thread,
        Some(instance.to_owned()),
        at.to_owned(),
    )
    .map(Some)
}

/// The thread's title from `seed`, when it has one, and the regeneration the message asks for,
/// with the `thread-title.generate` effect that runs it.
pub fn retitle(
    thread: &mut Thread,
    thread_id: &str,
    command_id: &str,
    message_id: &str,
    seed: Option<&str>,
    now: i64,
) -> Result<(Event, Effect), Refusal> {
    if let Some(seed) = seed {
        thread.set("title", json!(seed));
    }
    thread.set(
        "titleRegeneration",
        json!({ "requestId": command_id, "startedAt": iso(now) }),
    );
    thread.set("updatedAt", json!(iso(now)));
    let instance = thread.provider_instance_id().map(str::to_owned);
    let event = thread_event(
        "thread.metadata-updated",
        thread_id,
        thread,
        instance,
        iso(now),
    )?;
    let effect = Effect {
        id: format!("effect:{command_id}:thread-title.generate"),
        request: json!({
            "type": "thread-title.generate",
            "kind": { "type": "initial", "messageId": message_id },
        }),
    };
    Ok((event, effect))
}

/// Whether a queued run is held.
pub fn held(run: &Map<String, Value>) -> bool {
    run.get("queueHeld") == Some(&json!(true))
}

/// The held queued runs a person's message releases, each with the event that releases it.
pub fn releases<'a>(
    thread_id: &str,
    queued: impl IntoIterator<Item = &'a Map<String, Value>>,
    person: bool,
    now: &str,
) -> Vec<Event> {
    if !person {
        return Vec::new();
    }
    queued
        .into_iter()
        .filter(|run| held(run))
        .map(|run| crate::threads::control::hold_event(thread_id, run, false, now))
        .collect()
}

/// The place a run queued now takes: after every queued run, by its position or its ordinal.
pub fn queue_position<'a>(queued: impl IntoIterator<Item = &'a Map<String, Value>>) -> i64 {
    queued
        .into_iter()
        .map(|run| {
            run.get("queuePosition")
                .and_then(Value::as_i64)
                .unwrap_or_else(|| run.get("ordinal").and_then(Value::as_i64).unwrap_or(0))
        })
        .fold(0, i64::max)
        + 1
}

/// Where a retried steer queues again: ahead of the queued runs after it, so earlier steers stay
/// ahead even when their retries took newer ordinals. A queued run counts as earlier when its
/// ordinal is at most `after` or its message was shown before the retried one (`earlier`).
pub fn retry_position<'a>(
    queued: impl IntoIterator<Item = &'a Map<String, Value>>,
    after: i64,
    earlier: &std::collections::HashSet<String>,
) -> i64 {
    queue_position(queued.into_iter().filter(|run| {
        run.get("ordinal")
            .and_then(Value::as_i64)
            .is_some_and(|ordinal| ordinal <= after)
            || run
                .get("userMessageId")
                .and_then(Value::as_str)
                .is_some_and(|id| earlier.contains(id))
    }))
}

/// The queued runs a retried steer inserted at `position` moves back, each one place, with the
/// event that moves it; a held one is released too when the message released the queue
/// (`released`).
pub fn shifted_behind<'a>(
    thread_id: &str,
    queued: impl IntoIterator<Item = &'a Map<String, Value>>,
    position: i64,
    released: bool,
    now: &str,
) -> Vec<Event> {
    queued
        .into_iter()
        .filter_map(|run| {
            let current = run
                .get("queuePosition")
                .and_then(Value::as_i64)
                .unwrap_or_else(|| run.get("ordinal").and_then(Value::as_i64).unwrap_or(0));
            if current < position {
                return None;
            }
            let mut shifted = run.clone();
            shifted.insert("queuePosition".into(), json!(current + 1));
            if released && held(run) {
                shifted.insert("queueHeld".into(), json!(false));
            }
            Some(crate::threads::delegation::run_event(
                thread_id, shifted, now,
            ))
        })
        .collect()
}

/// What may not wait: a provider switch for a message that queues behind a run (`behind`) or
/// prepares a workspace first, and a restart continuation behind a run under way.
pub fn waits(
    switching: bool,
    behind: bool,
    prepares: bool,
    restart_continuation: bool,
) -> Result<(), Refusal> {
    if switching && (behind || prepares) {
        return Err(not_applied_yet(
            "a provider switch for a message that waits",
        ));
    }
    if behind && restart_continuation {
        return Err(not_applied_yet(
            "a restart continuation behind a run under way",
        ));
    }
    Ok(())
}

/// A switch's handoff, prepared before the message is decided.
#[derive(Debug, Clone, PartialEq)]
pub struct PreparedSwitch {
    /// The ordinal of the run it was prepared for.
    pub ordinal: i64,
    pub covered: Vec<String>,
    /// The provider thread it hands the conversation to.
    pub target: String,
    pub transfer_id: Value,
    pub handoff: Value,
}

impl PreparedSwitch {
    /// Whether it still fits the run the message makes: its ordinal, the runs the switch covers
    /// and the provider thread it hands them to.
    pub fn matches(&self, ordinal: i64, covered: &[String], target: &str) -> bool {
        self.ordinal == ordinal && self.covered == covered && self.target == target
    }
}

/// The handoff a provider switch takes: none when it covers no runs, else the prepared one,
/// which must still fit the run (`covered`, the ids of the runs it covers, and `target`).
pub fn switch_handoff<'a>(
    prepared: Option<&'a PreparedSwitch>,
    covers: bool,
    ordinal: i64,
    covered: &[String],
    target: &str,
) -> Result<Option<&'a PreparedSwitch>, Refusal> {
    match prepared {
        _ if !covers => Ok(None),
        Some(prepared) if prepared.matches(ordinal, covered, target) => Ok(Some(prepared)),
        _ => Err(not_applied_yet(
            "a provider switch whose thread changed while its handoff was prepared",
        )),
    }
}

/// A fork's first message's handoff, prepared before the message is decided.
#[derive(Debug, Clone, PartialEq)]
pub struct PreparedFork {
    /// The ordinal of the run it was prepared for.
    pub ordinal: i64,
    pub transfer_id: String,
    /// The provider thread it hands the conversation to.
    pub target: String,
    pub handoff: Value,
    /// The provider forks its own thread when the destination run starts.
    pub native: bool,
    pub native_available: bool,
}

/// A fresh session drops a fork's pending context, so it cannot start while one is applied.
pub fn fresh_over_fork(fresh: bool, pending_fork: bool) -> Result<(), Refusal> {
    if fresh && pending_fork {
        return Err(Refusal::Dispatch(FRESH_OVER_FORK.to_owned()));
    }
    Ok(())
}

/// Whether a side chat's pending fork has no source run, as one opened during its parent's
/// first turn: the digest of the parent's history is then its whole context, which needs the
/// provider it came from.
pub fn sourceless(side_chat: bool, pending: Option<&Map<String, Value>>) -> Result<bool, Refusal> {
    let without_source =
        side_chat && pending.is_some_and(|transfer| transfer["sourcePoint"]["runId"].is_null());
    if let Some(transfer) = pending.filter(|_| without_source)
        && transfer["sourceProviderInstanceId"].is_null()
    {
        return Err(Refusal::Dispatch(format!(
            "Pending fork transfer {} has no source provider.",
            transfer["id"].as_str().unwrap_or_default()
        )));
    }
    Ok(without_source)
}

/// The prepared handoff a fork's first message takes, which must still be for the run and the
/// transfer it applies; a native fork needs a provider that forks its own threads.
pub fn fork_handoff<'a>(
    prepared: Option<&'a PreparedFork>,
    ordinal: i64,
    transfer_id: &str,
) -> Result<&'a PreparedFork, Refusal> {
    match prepared {
        Some(prepared) if prepared.native && !prepared.native_available => {
            Err(not_applied_yet("a native fork"))
        }
        Some(prepared) if prepared.ordinal == ordinal && prepared.transfer_id == transfer_id => {
            Ok(prepared)
        }
        _ => Err(not_applied_yet(
            "a fork whose source changed while its handoff was prepared",
        )),
    }
}

/// A handoff prepared for a message to an imported thread.
#[derive(Debug, Clone, PartialEq)]
pub struct PreparedImport {
    /// The ordinal of the run it was prepared for.
    pub ordinal: i64,
    /// The provider thread it was prepared for.
    pub target: String,
    pub handoff: Value,
}

/// `shouldPrepareLegacyImportHandoff`: the imported transcript handed to the first turn, when
/// the thread `needs` one, prepared for the run and the provider thread it goes to.
pub fn import_handoff(
    needs: bool,
    prepared: Option<&PreparedImport>,
    ordinal: i64,
    target: &str,
) -> Result<Option<Value>, Refusal> {
    match (needs, prepared) {
        (false, _) => Ok(None),
        (true, Some(prepared)) if prepared.ordinal == ordinal && prepared.target == target => {
            Ok(Some(prepared.handoff.clone()))
        }
        (true, _) => Err(not_applied_yet(
            "an imported thread that changed while its handoff was prepared",
        )),
    }
}

fn live(session: &BoundSession) -> bool {
    session.status != "stopped" && session.status != "error"
}

/// The sessions a provider switch releases (`create_with_handoff`): the live ones of other
/// instances. Upstream keeps one that runs background work; own mode reads that work for the
/// thread as a whole, so `background` keeps them all.
pub fn switch_releases<'a>(
    bound: &'a [BoundSession],
    instance: &str,
    background: bool,
) -> Vec<&'a BoundSession> {
    bound
        .iter()
        .filter(|session| session.provider_instance_id != instance && live(session))
        .filter(|_| !background)
        .collect()
}

/// The sessions a fresh session would release (`sessionsReleasedByFreshContext`), each once:
/// the other instances' live sessions after a switch (`instance_changed`), and the session of
/// the active provider thread when it hosts one native thread.
pub fn fresh_candidates<'a>(
    bound: &'a [BoundSession],
    instance_changed: bool,
    instance: &str,
    active_session: Option<&str>,
) -> Vec<&'a BoundSession> {
    let mut released: Vec<&BoundSession> = Vec::new();
    for session in bound
        .iter()
        .filter(|session| live(session))
        .filter(|session| instance_changed && session.provider_instance_id != instance)
        .chain(
            bound
                .iter()
                .filter(|session| live(session))
                .filter(|session| {
                    Some(session.id.as_str()) == active_session && !session.hosts_many_threads
                }),
        )
    {
        if !released.iter().any(|kept| kept.id == session.id) {
            released.push(session);
        }
    }
    released
}

/// The sessions a fresh session releases of its `candidates`, but the one the run goes to.
/// When releasing them ends background work (`ends_background`), a person waits or presses
/// Stop; a schedule has nobody to do either, so it leaves them running.
pub fn fresh_releases<'a>(
    mut candidates: Vec<&'a BoundSession>,
    ends_background: bool,
    scheduled: bool,
    new_session: Option<&str>,
) -> Result<Vec<&'a BoundSession>, Refusal> {
    if ends_background {
        if scheduled {
            candidates.clear();
        } else {
            return Err(Refusal::Dispatch(FRESH_ENDS_BACKGROUND.to_owned()));
        }
    }
    candidates.retain(|session| Some(session.id.as_str()) != new_session);
    Ok(candidates)
}

/// The events that detach `sessions` from the thread and the effects that release them.
pub fn detaches(
    thread_id: &str,
    command_id: &str,
    sessions: &[&BoundSession],
    now: &str,
    reason: &str,
) -> (Vec<Event>, Vec<Effect>) {
    sessions
        .iter()
        .map(|session| {
            (
                detached_event(thread_id, session, now, reason),
                detach_effect(command_id, session, reason, false),
            )
        })
        .unzip()
}

/// The `provider-turn.start` effect that starts the run.
pub fn start_effect(command_id: &str, run_id: &str) -> Effect {
    Effect {
        id: format!("effect:{command_id}:provider-turn.start:{run_id}"),
        request: json!({ "type": "provider-turn.start", "runId": run_id }),
    }
}
