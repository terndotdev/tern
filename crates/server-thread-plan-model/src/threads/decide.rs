//! What each thread command does to a thread, ported from `Orchestrator.ts`
//! (`dispatchThreadMutation`, `dispatchThreadVisit`, the `thread.delete` and `thread.archive`
//! cases of `dispatchOnce`) and `ThreadDeletion.ts` (`planThreadDeletion`), from the state
//! `tern-server-threads`' `decide` reads in the command's transaction and hands in (`Facts`).
//!
//! A decision returns the events and effects to commit, or why upstream refuses the command, word
//! for word. Where upstream would change state own mode does not hold yet, the command is not
//! applied and nothing is written. Provider sessions a command detaches get a
//! `provider-session.detached` event and a `provider-session.detach` effect. The events archive
//! and delete add for the thread's runs and delegated cohorts read the store, so `decide` puts
//! them right after the thread's own event (`decide::SPLICE_AT`), and what a settle ends, its
//! automatic queued runs (`automatic_queued_runs`) and open questions, before it.

use serde_json::{Map, Value, json};
use tern_server_projection_model::shell::schemas::{
    LIMIT_RECOVERY, MODEL_SELECTION, PULL_REQUEST_LINK, opens,
};
use tern_server_projection_model::thread::{Thread, Unreadable};
use tern_server_wire::schema::encode;
use tern_server_wire::time::{iso, parse_millis};

use super::control::latest_executed;
use super::opens::record_open;
use super::plan::{Effect, Event, Plan, Refusal, not_applied};
use super::work::{BoundSession, QueuedMessage, Work};
use crate::turns::selection::{Plan as Selection, Transition};

/// Where the events that archive and delete read from the store go in the plan: after the
/// thread's own event, before the sessions it detaches.
pub const SPLICE_AT: usize = 1;

/// `OrchestrationV2LimitRecoveryUpdate`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LimitRecoveryUpdate {
    pub run_id: String,
    pub reset_at: String,
    pub auto_resume: Option<bool>,
    pub snooze: Option<bool>,
}

/// A command `dispatchThreadMutation` decides, borrowed from the decoded command.
#[derive(Debug, Clone, Copy)]
pub enum Mutation<'a> {
    MetadataUpdate {
        title: Option<&'a str>,
        regenerate_title: Option<bool>,
        /// `None` when omitted, `Some(None)` for `null`, `Some(Some(_))` for an object.
        limit_recovery: Option<Option<&'a LimitRecoveryUpdate>>,
    },
    Archive,
    Unarchive,
    Pin {
        order_key: Option<&'a str>,
    },
    Unpin,
    PinReorder {
        order_key: &'a str,
    },
    ActiveReorder {
        order_key: &'a str,
    },
    MarkUnread,
    RuntimeModeSet {
        runtime_mode: &'a str,
    },
    InteractionModeSet {
        interaction_mode: &'a str,
    },
    Settle {
        expected_latest_run_id: Option<&'a str>,
        settled_at: Option<&'a str>,
    },
    Unsettle {
        /// `None` when absent, `Some(None)` for an explicit `null`.
        restore_unsettled_at: Option<Option<&'a str>>,
    },
    Snooze {
        snoozed_until: &'a str,
    },
    Unsnooze,
    ModelSelectionSet {
        model_selection: &'a Value,
        plan: Option<&'a Selection>,
        expected_selection: Option<&'a Value>,
    },
}

impl Mutation<'_> {
    /// Whether the command detaches provider sessions, so the thread's bound sessions are read.
    pub fn detaches(&self) -> bool {
        matches!(
            self,
            Mutation::ModelSelectionSet { plan: Some(_), .. }
                | Mutation::Archive
                | Mutation::Settle { .. }
                | Mutation::RuntimeModeSet { .. }
        )
    }

    /// Whether ending the background work its detached sessions run refuses the command.
    pub fn guards_background_work(&self) -> bool {
        matches!(
            self,
            Mutation::RuntimeModeSet { .. } | Mutation::ModelSelectionSet { .. }
        )
    }
}

/// A queued run, with the message it sends when one is recorded.
#[derive(Debug, Clone)]
pub struct QueuedRun {
    pub id: String,
    pub message: Option<QueuedMessage>,
}

/// What `dispatchThreadMutation` reads of a thread besides the command.
#[derive(Debug)]
pub struct Facts {
    pub thread: Thread,
    pub work: Work,
    /// The thread's queued runs in order (settle and snooze).
    pub queued: Vec<QueuedRun>,
    /// Background work settling would end (`awaitedSessionWork`), read when no run is running.
    pub awaited_background_work: bool,
    /// Whether a usage limit holds the user's queued runs (snooze).
    pub queue_held: bool,
    /// The latest executed run, when it failed, and its root failure (limit recovery).
    pub failed_run: Option<Map<String, Value>>,
    pub failure: Option<Map<String, Value>>,
    /// The thread's bound provider sessions, by `updated_at` then id.
    pub bound_sessions: Vec<BoundSession>,
    /// Why ending the detached sessions' background work refuses the command, when it would.
    pub ends_background_work: Option<&'static str>,
    /// The latest run's completion time as the thread's shell reports it (mark unread).
    pub latest_run_completed_at: Result<Option<i64>, Refusal>,
    /// The running turn's provider session and thread (a model selection applied in session).
    pub running_turn_session: Option<(String, String)>,
}

impl Facts {
    /// The thread and its records, with nothing else read.
    pub fn new(thread: Thread, work: Work) -> Self {
        Self {
            thread,
            work,
            queued: Vec::new(),
            awaited_background_work: false,
            queue_held: false,
            failed_run: None,
            failure: None,
            bound_sessions: Vec::new(),
            ends_background_work: None,
            latest_run_completed_at: Ok(None),
            running_turn_session: None,
        }
    }
}

pub fn unreadable(_: Unreadable) -> Refusal {
    Refusal::NotApplied("a thread whose stored payload Rust cannot write back exactly".to_owned())
}

/// The event a thread change commits, with the thread as its payload.
pub fn thread_event(kind: &'static str, updated: &Thread, now: &str) -> Result<Event, Refusal> {
    let payload = updated.encode().map_err(unreadable)?;
    Ok(Event {
        kind,
        thread_id: updated.id().to_owned(),
        provider_instance_id: updated.provider_instance_id().map(str::to_owned),
        occurred_at: now.to_owned(),
        thread: Some(payload.clone()),
        payload,
        ..Event::default()
    })
}

fn effect(command_id: &str, kind: &str, request: Value) -> Effect {
    Effect {
        id: format!("effect:{command_id}:{kind}"),
        request,
    }
}

/// `provider-session.detached` for a session the command detaches from the thread.
pub fn detached_event(thread_id: &str, session: &BoundSession, now: &str, reason: &str) -> Event {
    let mut payload = Map::new();
    payload.insert("providerSessionId".into(), json!(session.id));
    payload.insert("detachedAt".into(), json!(now));
    payload.insert("reason".into(), json!(reason));
    Event {
        kind: "provider-session.detached",
        thread_id: thread_id.to_owned(),
        provider_instance_id: Some(session.provider_instance_id.clone()),
        driver: Some(session.driver.clone()),
        occurred_at: now.to_owned(),
        payload,
        ..Event::default()
    }
}

/// The `provider-session.detach` effect that releases the session the event detached. A
/// terminal detach (archive, delete) revokes the thread's MCP credential.
pub fn detach_effect(
    command_id: &str,
    session: &BoundSession,
    detail: &str,
    revoke: bool,
) -> Effect {
    let mut request = json!({
        "type": "provider-session.detach",
        "providerSessionId": session.id,
        "detail": detail,
    });
    if revoke {
        request["revokeMcpCredential"] = json!(true);
    }
    Effect {
        id: format!("effect:{command_id}:provider-session.detach:{}", session.id),
        request,
    }
}

/// `withPullRequestWatch(link, undefined)` on each of a thread's pull requests.
pub fn end_watches(thread: &mut Thread) -> Result<(), Refusal> {
    let Some(Value::Array(links)) = thread.get("pullRequests").cloned() else {
        return Ok(());
    };
    let mut ended = Vec::with_capacity(links.len());
    for link in links {
        let Value::Object(mut link) = link else {
            return Err(unreadable(Unreadable));
        };
        let previous = link.shift_remove("watch");
        let ended_watch = link.shift_remove("endedWatch");
        if let Some(watch) = previous.or(ended_watch) {
            link.insert("endedWatch".to_owned(), watch);
        }
        ended.push(encode(&PULL_REQUEST_LINK, &Value::Object(link)).ok_or(unreadable(Unreadable))?);
    }
    thread.set("pullRequests", Value::Array(ended));
    Ok(())
}

/// `{ ...limitRecovery, ...changes }`, re-encoded in the schema's order.
pub fn limit_recovery_with(recovery: &Value, changes: &[(&str, Value)]) -> Result<Value, Refusal> {
    let Value::Object(mut recovery) = recovery.clone() else {
        return Err(unreadable(Unreadable));
    };
    for (key, value) in changes {
        recovery.insert((*key).to_owned(), value.clone());
    }
    encode(&LIMIT_RECOVERY, &Value::Object(recovery)).ok_or(unreadable(Unreadable))
}

/// A JavaScript truthy check for a stored object field.
fn truthy(value: &Value) -> bool {
    !value.is_null() && value != &Value::Bool(false)
}

/// Whether a run is under way: preparing, starting, running or waiting.
fn active(status: &str) -> bool {
    matches!(status, "preparing" | "starting" | "running" | "waiting")
}

/// Whether one of the thread's runs is under way, when settling reads no background work.
pub fn running(work: &Work) -> bool {
    work.runs.iter().any(|run| active(&run.status))
}

/// The `thread.archive` and `thread.unarchive` case of `dispatchOnce`: whether a side chat follows
/// its parent. Archive takes the side chats that are not archived; unarchive restores only the
/// ones the parent's archive took, not ones archived before it.
pub fn side_chat_follows(
    archiving: bool,
    side_chat_archived_at: Option<i64>,
    parent_archived_at: Option<i64>,
) -> bool {
    if archiving {
        side_chat_archived_at.is_none()
    } else {
        side_chat_archived_at
            .zip(parent_archived_at)
            .is_some_and(|(side_chat, parent)| side_chat >= parent)
    }
}

/// `dispatchThreadVisit`.
pub fn visit(
    thread_id: &str,
    thread: &Thread,
    visited_at: &str,
    opened: bool,
    search_query: Option<&str>,
    now: i64,
) -> Result<Plan, Refusal> {
    let id = thread_id;
    if thread.deleted() {
        return Err(Refusal::Dispatch(format!("Thread {id} is deleted.")));
    }
    let Some(visited) = parse_millis(visited_at) else {
        return Err(Refusal::Dispatch(format!(
            "Thread {id} visit time {visited_at} is not a valid timestamp."
        )));
    };
    let moves_forward = thread
        .millis("lastVisitedAt")
        .is_none_or(|last| visited > last);
    let opens = opened.then(|| {
        let previous = thread.get("opens").map(opens).unwrap_or(Value::Null);
        record_open(&previous, now, search_query)
    });
    if !moves_forward && opens.is_none() {
        return Ok(Plan::default());
    }
    let last_visited_at = if moves_forward {
        Value::String(iso(visited))
    } else {
        thread.get("lastVisitedAt").cloned().unwrap_or(Value::Null)
    };
    let mut payload = Map::new();
    payload.insert("lastVisitedAt".to_owned(), last_visited_at.clone());
    let mut visited_thread = thread.clone();
    visited_thread.set("lastVisitedAt", last_visited_at);
    if let Some(opens) = opens {
        payload.insert("opens".to_owned(), opens.clone());
        visited_thread.set("opens", opens);
    }
    let projected = visited_thread.encode().map_err(unreadable)?;
    Ok(Plan {
        events: vec![Event {
            kind: "thread.visit-recorded",
            thread_id: id.to_owned(),
            provider_instance_id: thread.provider_instance_id().map(str::to_owned),
            occurred_at: iso(now),
            payload,
            thread: Some(projected),
            ..Event::default()
        }],
        ..Plan::default()
    })
}

/// The sessions a command detaches from the thread: every live one for archive and settle, the
/// ones a model selection releases, and the ones that cannot switch runtime mode in place.
pub fn detaching(mutation: &Mutation<'_>, bound: &[BoundSession]) -> Vec<BoundSession> {
    let chosen: Vec<&BoundSession> = match mutation {
        Mutation::ModelSelectionSet {
            plan: Some(plan), ..
        } => bound
            .iter()
            .filter(|session| plan.release.contains(&session.id))
            .collect(),
        Mutation::Archive | Mutation::Settle { .. } => bound.iter().collect(),
        Mutation::RuntimeModeSet { .. } => bound
            .iter()
            .filter(|session| !session.switches_runtime_mode)
            .collect(),
        _ => Vec::new(),
    };
    chosen
        .into_iter()
        .filter(|session| session.status != "stopped" && session.status != "error")
        .cloned()
        .collect()
}

/// The queued runs a settle cancels, since nobody waits for them to be sent: an agent's message, a
/// wake, a delegated result or a scheduled task's prompt. Any other is the user's, which holds the
/// settle back.
pub fn automatic_queued_runs(queued: &[QueuedRun]) -> Vec<&str> {
    queued
        .iter()
        .filter(|run| {
            run.message.as_ref().is_some_and(|message| {
                message.user && (!message.created_by_user || message.automatic)
            })
        })
        .map(|run| run.id.as_str())
        .collect()
}

/// The queued runs the user sent, which snoozing holds: runs whose message is not automatic.
pub fn user_queued_runs(queued: &[QueuedRun]) -> Vec<&str> {
    queued
        .iter()
        .filter(|run| {
            !run.message
                .as_ref()
                .is_some_and(|message| message.automatic)
        })
        .map(|run| run.id.as_str())
        .collect()
}

/// The latest run that ran, when it failed: the one a usage-limit recovery arms and whose limit
/// can hold the queue.
pub fn failed_run(runs: &[Map<String, Value>]) -> Option<&Map<String, Value>> {
    latest_executed(runs).filter(|run| run.get("status").and_then(Value::as_str) == Some("failed"))
}

/// The provider instances whose usage limit holds the user's queued runs when it holds every one
/// of them, one for each run, or `None` when the latest run did not fail, so nothing holds them.
pub fn holding_instances<'a>(
    runs: &'a [Map<String, Value>],
    user_runs: &[&str],
) -> Option<Vec<Option<&'a str>>> {
    failed_run(runs)?;
    Some(
        runs.iter()
            .filter(|run| {
                run.get("id")
                    .and_then(Value::as_str)
                    .is_some_and(|run_id| user_runs.contains(&run_id))
            })
            .map(|run| run.get("providerInstanceId").and_then(Value::as_str))
            .collect(),
    )
}

/// The effects a deleted thread's outbox drops, with why: a continuation would hold off the
/// purge, and a late title would bring text back.
pub fn deleted_effects() -> (&'static [&'static str], String) {
    (
        &["provider-runtime.continue", "thread-title.generate"],
        "Thread deleted.".to_owned(),
    )
}

/// `dispatchThreadMutation` for the commands own mode applies, with the thread's own event first
/// and the sessions it detaches last (`SPLICE_AT`).
pub fn mutate(
    command_id: &str,
    thread_id: &str,
    mutation: &Mutation<'_>,
    facts: &Facts,
    now: i64,
) -> Result<Plan, Refusal> {
    let thread = &facts.thread;
    let work = &facts.work;
    let id = thread_id;
    let dispatch = |cause: String| Err(Refusal::Dispatch(cause));
    if thread.deleted() {
        return dispatch(format!("Thread {id} is deleted."));
    }
    if matches!(mutation, Mutation::Archive) && thread.archived() {
        return dispatch(format!("Thread {id} is already archived."));
    }
    if matches!(mutation, Mutation::Archive) && work.running_delegated_tasks {
        return dispatch(format!(
            "Thread {id} has running delegated tasks. Wait for them or cancel them before archiving."
        ));
    }
    if matches!(mutation, Mutation::Unarchive) && !thread.archived() {
        return dispatch(format!("Thread {id} is not archived."));
    }
    let blocked_while_archived = matches!(
        mutation,
        Mutation::Settle { .. }
            | Mutation::Unsettle { .. }
            | Mutation::Snooze { .. }
            | Mutation::Unsnooze
            | Mutation::Pin { .. }
            | Mutation::Unpin
            | Mutation::PinReorder { .. }
            | Mutation::ActiveReorder { .. }
    );
    if blocked_while_archived && thread.archived() {
        return dispatch(format!("Thread {id} is archived."));
    }
    if matches!(mutation, Mutation::PinReorder { .. }) && !thread.has("pinnedAt") {
        return dispatch(format!(
            "Thread {id} is not pinned and cannot be reordered."
        ));
    }
    if matches!(mutation, Mutation::ActiveReorder { .. })
        && (thread.has("pinnedAt") || thread.settled_override() == Some("settled"))
    {
        return dispatch(format!(
            "Thread {id} is not active and cannot be reordered."
        ));
    }
    if let Mutation::Settle {
        expected_latest_run_id,
        ..
    } = mutation
    {
        check_settle(id, facts, *expected_latest_run_id)?;
    }
    if let Mutation::MetadataUpdate {
        limit_recovery: Some(Some(update)),
        ..
    } = mutation
    {
        check_limit_recovery(facts, update, now)?;
    }
    // Archive and settle detach every session bound to the thread, and a runtime mode change
    // the ones that cannot switch in place.
    if let Mutation::ModelSelectionSet {
        plan,
        expected_selection,
        ..
    } = mutation
    {
        if let Some(expected) = expected_selection
            && thread
                .get("modelSelection")
                .and_then(|current| encode(&MODEL_SELECTION, current))
                .as_ref()
                != Some(*expected)
        {
            return dispatch("The thread's model selection changed. Read it and retry.".to_owned());
        }
        let Some(plan) = plan else {
            return Err(not_applied(
                "a model selection the provider did not plan",
                "PR 9a-3",
            ));
        };
        if let Some(instance) = &plan.missing_adapter {
            return Err(Refusal::Caused {
                name: "OrchestratorProviderAdapterError",
                message: format!(
                    "Provider adapter failed while dispatching orchestration command {command_id}."
                ),
                cause: json!({
                    "name": "ProviderAdapterRegistryLookupError",
                    "message": format!(
                        "No orchestration provider adapter is registered for {instance}."
                    ),
                }),
            });
        }
        match &plan.transition {
            Transition::Reject(reason) => {
                return dispatch(reason.clone());
            }
            // No adapter plans this for its own instance today.
            Transition::CreateWithHandoff if plan.has_current && !plan.instance_changed => {
                return Err(not_applied(
                    "a model change that hands the conversation to a new provider thread",
                    "no provider adapter plans it",
                ));
            }
            _ => {}
        }
        if (plan.instance_changed || !plan.release.is_empty())
            && work.runs.iter().any(|run| active(&run.status))
        {
            return Err(Refusal::Failed {
                name: "OrchestratorProviderSelectionBusyError",
                message: format!(
                    "Thread {id} has an active turn. Wait for it to finish, then retry the provider selection change."
                ),
            });
        }
    }
    let detached = detaching(mutation, &facts.bound_sessions);
    // Upstream asks each live session whether background work would end with it; own mode reads
    // the projection's, which the sessions report.
    if mutation.guards_background_work()
        && let Some(refusal) = facts.ends_background_work
    {
        return dispatch(refusal.to_owned());
    }
    let now_iso = iso(now);
    let mut snoozed_until = None;
    if let Mutation::Snooze {
        snoozed_until: until,
    } = mutation
    {
        snoozed_until = Some(check_snooze(id, facts, until, now)?);
    }
    let mut restored_unsettled_at = None;
    if let Mutation::Unsettle {
        restore_unsettled_at: Some(restore),
    } = mutation
    {
        restored_unsettled_at = Some(match restore {
            None => Value::Null,
            Some(at) => match parse_millis(at) {
                Some(at) => Value::String(iso(at)),
                None => {
                    return dispatch(format!(
                        "Thread {id} unsettle anchor {at} is not a valid time."
                    ));
                }
            },
        });
    }
    let mut mark_unread_visited_at = None;
    if matches!(mutation, Mutation::MarkUnread) {
        match &facts.latest_run_completed_at {
            Err(refusal) => return Err(refusal.clone()),
            Ok(None) => {
                return dispatch(format!("Thread {id} has no completed run to mark unread."));
            }
            Ok(Some(completed)) => mark_unread_visited_at = Some(iso(completed - 1)),
        }
    }

    let now_value = Value::String(now_iso.clone());
    let mut updated = thread.clone();
    let mut undefined = Vec::new();
    // `key: thread.key` (or `thread.key?.map(…)`) on a thread without the key.
    let mut keep_undefined = |key: &'static str| {
        if !thread.0.contains_key(key) {
            undefined.push(key);
        }
    };
    let event_kind = match mutation {
        Mutation::Archive => {
            updated.set("archivedAt", now_value.clone());
            updated.set("titleRegeneration", Value::Null);
            updated.set("guestShare", Value::Null);
            end_watches(&mut updated)?;
            keep_undefined("pullRequests");
            updated.set("updatedAt", now_value.clone());
            "thread.archived"
        }
        Mutation::Unarchive => {
            updated.set("archivedAt", Value::Null);
            updated.set("updatedAt", now_value.clone());
            "thread.unarchived"
        }
        Mutation::Settle { settled_at, .. } => {
            let was_pinned = thread.has("pinnedAt");
            let already_settled = thread.settled_override() == Some("settled")
                && thread.has("settledAt")
                && !was_pinned;
            updated.set("settledOverride", json!("settled"));
            let settled_at = if already_settled {
                thread.get("settledAt").cloned().unwrap_or(Value::Null)
            } else {
                match settled_at {
                    Some(at) => Value::String(iso(parse_millis(at).unwrap_or(now))),
                    None => now_value.clone(),
                }
            };
            updated.set("settledAt", settled_at);
            if let Some(recovery) = thread.get("limitRecovery").filter(|value| truthy(value)) {
                updated.set(
                    "limitRecovery",
                    limit_recovery_with(
                        recovery,
                        &[("autoResume", json!(false)), ("snooze", json!(false))],
                    )?,
                );
            }
            end_watches(&mut updated)?;
            keep_undefined("limitRecovery");
            keep_undefined("pullRequests");
            updated.set("unsettledAt", Value::Null);
            updated.set("pinnedAt", Value::Null);
            updated.set("pinOrderKey", Value::Null);
            updated.set("activeOrderKey", Value::Null);
            updated.set("snoozedUntil", Value::Null);
            updated.set("snoozedAt", Value::Null);
            let keeps_time =
                already_settled && !thread.has("snoozedUntil") && !thread.has("snoozedAt");
            if !keeps_time {
                updated.set("updatedAt", now_value.clone());
            }
            "thread.settled"
        }
        Mutation::Unsettle { .. } => {
            let already_active = thread.settled_override() == Some("active");
            updated.set("settledOverride", json!("active"));
            updated.set("settledAt", Value::Null);
            let unsettled_at = if already_active {
                thread.get("unsettledAt").cloned().unwrap_or(Value::Null)
            } else {
                restored_unsettled_at.unwrap_or_else(|| now_value.clone())
            };
            updated.set("unsettledAt", unsettled_at);
            if !already_active {
                updated.set("updatedAt", now_value.clone());
            }
            "thread.unsettled"
        }
        Mutation::Snooze { .. } => {
            updated.set(
                "snoozedUntil",
                Value::String(iso(snoozed_until.unwrap_or(now))),
            );
            let recovery = match thread.get("limitRecovery").filter(|value| truthy(value)) {
                Some(recovery) => limit_recovery_with(recovery, &[("snooze", json!(false))])?,
                None => Value::Null,
            };
            updated.set("limitRecovery", recovery);
            updated.set("snoozedAt", now_value.clone());
            updated.set("updatedAt", now_value.clone());
            "thread.snoozed"
        }
        Mutation::Unsnooze => {
            let already_awake = !thread.has("snoozedUntil");
            updated.set("snoozedUntil", Value::Null);
            updated.set("snoozedAt", Value::Null);
            if already_awake {
                if let Some(wake) = thread.get("lastSnoozeWakeAt") {
                    updated.set("lastSnoozeWakeAt", wake.clone());
                } else {
                    updated.remove("lastSnoozeWakeAt");
                    keep_undefined("lastSnoozeWakeAt");
                }
            } else {
                updated.set("lastSnoozeWakeAt", now_value.clone());
                updated.set("updatedAt", now_value.clone());
            }
            "thread.unsnoozed"
        }
        Mutation::Pin { order_key } => {
            let already_pinned = thread.has("pinnedAt");
            let settled = thread.settled_override() == Some("settled");
            let promotes = settled || thread.has("snoozedUntil");
            if !already_pinned {
                updated.set("pinnedAt", now_value.clone());
                if let Some(order_key) = order_key {
                    updated.set("pinOrderKey", json!(order_key));
                }
            }
            if settled {
                updated.set("settledOverride", json!("active"));
                updated.set("settledAt", Value::Null);
                updated.set("unsettledAt", now_value.clone());
            }
            updated.set("snoozedUntil", Value::Null);
            updated.set("snoozedAt", Value::Null);
            if thread.has("snoozedUntil") {
                updated.set("lastSnoozeWakeAt", now_value.clone());
            } else if !thread.0.contains_key("lastSnoozeWakeAt") {
                updated.remove("lastSnoozeWakeAt");
                keep_undefined("lastSnoozeWakeAt");
            }
            if !already_pinned || promotes {
                updated.set("updatedAt", now_value.clone());
            }
            "thread.pinned"
        }
        Mutation::Unpin => {
            let already_unpinned = !thread.has("pinnedAt");
            updated.set("pinnedAt", Value::Null);
            updated.set("pinOrderKey", Value::Null);
            if !already_unpinned {
                updated.set("updatedAt", now_value.clone());
            }
            "thread.unpinned"
        }
        Mutation::PinReorder { order_key } => {
            let unchanged = thread.text("pinOrderKey") == Some(*order_key);
            updated.set("pinOrderKey", json!(order_key));
            if !unchanged {
                updated.set("updatedAt", now_value.clone());
            }
            "thread.pin-reordered"
        }
        Mutation::ActiveReorder { order_key } => {
            updated.set("activeOrderKey", json!(order_key));
            "thread.active-reordered"
        }
        Mutation::MarkUnread => {
            updated.set(
                "lastVisitedAt",
                Value::String(mark_unread_visited_at.unwrap_or_default()),
            );
            let expired = thread
                .millis("snoozedUntil")
                .is_some_and(|until| until <= now);
            if expired {
                let until = thread.get("snoozedUntil").cloned().unwrap_or(Value::Null);
                updated.set("snoozedUntil", Value::Null);
                updated.set("snoozedAt", Value::Null);
                updated.set("lastSnoozeWakeAt", until);
            }
            "thread.marked-unread"
        }
        Mutation::MetadataUpdate {
            title,
            regenerate_title,
            limit_recovery,
        } => {
            if let Some(title) = title {
                updated.set("title", json!(title));
                updated.set("titleRenamed", json!(true));
            }
            if let Some(recovery_update) = limit_recovery {
                let old_recovery = thread
                    .get("limitRecovery")
                    .filter(|value| !value.is_null())
                    .cloned();
                let new_recovery = match recovery_update {
                    None => Value::Null,
                    Some(update) => recovery_from(command_id, update, old_recovery.as_ref())?,
                };
                updated.set("limitRecovery", new_recovery.clone());
                let new_reset_ms = new_recovery
                    .get("resetAt")
                    .and_then(Value::as_str)
                    .and_then(parse_millis);
                if new_recovery.get("snooze") == Some(&json!(true))
                    && let Some(reset_ms) = new_reset_ms
                    && reset_ms > now
                {
                    updated.set("snoozedUntil", Value::String(iso(reset_ms)));
                    updated.set("snoozedAt", now_value.clone());
                } else if let Some(old) = &old_recovery
                    && old.get("snooze").is_some_and(truthy)
                    && let Some(snoozed_until_ms) = thread.millis("snoozedUntil")
                    && old
                        .get("resetAt")
                        .and_then(Value::as_str)
                        .and_then(parse_millis)
                        == Some(snoozed_until_ms)
                {
                    updated.set("snoozedUntil", Value::Null);
                    updated.set("snoozedAt", Value::Null);
                    updated.set("lastSnoozeWakeAt", now_value.clone());
                }
            }
            if *regenerate_title == Some(true) {
                updated.set(
                    "titleRegeneration",
                    json!({ "requestId": command_id, "startedAt": now_iso }),
                );
            } else if *regenerate_title == Some(false) || title.is_some() {
                updated.set("titleRegeneration", Value::Null);
            }
            updated.set("updatedAt", now_value.clone());
            "thread.metadata-updated"
        }
        Mutation::RuntimeModeSet { runtime_mode } => {
            updated.set("runtimeMode", json!(runtime_mode));
            updated.set("updatedAt", now_value.clone());
            "thread.runtime-mode-updated"
        }
        Mutation::InteractionModeSet { interaction_mode } => {
            updated.set("interactionMode", json!(interaction_mode));
            updated.set("updatedAt", now_value.clone());
            "thread.interaction-mode-updated"
        }
        Mutation::ModelSelectionSet {
            model_selection, ..
        } => {
            let switched = thread.provider_instance_id() != model_selection["instanceId"].as_str();
            updated.set("providerInstanceId", model_selection["instanceId"].clone());
            updated.set("modelSelection", (*model_selection).clone());
            updated.set("updatedAt", now_value.clone());
            if switched {
                "thread.provider-switched"
            } else {
                "thread.model-selection-updated"
            }
        }
    };
    let mut event = thread_event(event_kind, &updated, &now_iso)?;
    event.undefined = undefined;
    let mut plan = Plan {
        events: vec![event],
        ..Plan::default()
    };
    // Ending a guest share releases the files its waiting messages hold.
    if matches!(mutation, Mutation::Archive) && thread.has("guestShare") {
        return Err(not_applied(
            "ending a thread's guest share",
            "guest links are not ported",
        ));
    }
    if matches!(mutation, Mutation::Archive | Mutation::Settle { .. }) && work.pending_link_requests
    {
        return Err(not_applied(
            "closing a thread's pending link requests",
            "PR 13",
        ));
    }
    // A running turn whose session can take the new selection gets it now; otherwise its next
    // turn does.
    if let Mutation::ModelSelectionSet {
        model_selection,
        plan: Some(selection),
        ..
    } = mutation
        && !selection.instance_changed
        && selection.release.is_empty()
        && let Some((provider_session_id, provider_thread_id)) = &facts.running_turn_session
        && selection.applies_in_session.contains(provider_session_id)
    {
        plan.effects.push(effect(
            command_id,
            "provider-session.apply-model-selection",
            json!({
                "type": "provider-session.apply-model-selection",
                "providerSessionId": provider_session_id,
                "providerThreadId": provider_thread_id,
                "modelSelection": model_selection,
            }),
        ));
    }
    if matches!(mutation, Mutation::MetadataUpdate { title: Some(_), .. })
        && updated.text("title") != thread.text("title")
    {
        let title = updated.text("title").unwrap_or_default();
        plan.effects.push(effect(
            command_id,
            "provider-session.apply-thread-title",
            json!({ "type": "provider-session.apply-thread-title", "title": title }),
        ));
    }
    if matches!(
        mutation,
        Mutation::MetadataUpdate {
            regenerate_title: Some(true),
            ..
        }
    ) {
        plan.effects.push(effect(
            command_id,
            "thread-title.generate",
            json!({ "type": "thread-title.generate", "kind": { "type": "regenerate" } }),
        ));
    }
    let reason = match mutation {
        Mutation::Archive => "Thread archived.",
        Mutation::Settle { .. } => "Thread settled.",
        Mutation::RuntimeModeSet { .. } => "Runtime mode changed.",
        _ => "Provider or model selection changed.",
    };
    for session in &detached {
        plan.events
            .push(detached_event(id, session, &now_iso, reason));
        plan.effects.push(detach_effect(
            command_id,
            session,
            reason,
            matches!(mutation, Mutation::Archive),
        ));
    }
    if matches!(mutation, Mutation::Archive) {
        plan.effects.push(effect(
            command_id,
            "terminal.cleanup",
            json!({ "type": "terminal.cleanup" }),
        ));
    }
    Ok(plan)
}

/// The recovery a `limitRecovery` update sets, keeping what it leaves out from the recovery of
/// the same run and reset.
fn recovery_from(
    command_id: &str,
    update: &LimitRecoveryUpdate,
    old_recovery: Option<&Value>,
) -> Result<Value, Refusal> {
    let previous = old_recovery.filter(|prev| {
        prev.get("runId").and_then(Value::as_str) == Some(update.run_id.as_str())
            && prev.get("resetAt").and_then(Value::as_str) == Some(update.reset_at.as_str())
    });
    let auto_resume = update.auto_resume.unwrap_or_else(|| {
        previous
            .and_then(|prev| prev.get("autoResume"))
            .and_then(Value::as_bool)
            .unwrap_or(false)
    });
    let snooze = update.snooze.unwrap_or_else(|| {
        previous
            .and_then(|prev| prev.get("snooze"))
            .and_then(Value::as_bool)
            .unwrap_or(false)
    });
    encode(
        &LIMIT_RECOVERY,
        &json!({
            "requestId": command_id,
            "runId": update.run_id,
            "resetAt": update.reset_at,
            "autoResume": auto_resume,
            "snooze": snooze,
        }),
    )
    .ok_or(unreadable(Unreadable))
}

/// Validates `thread.metadata.update` with `limitRecovery` against the latest executed run's
/// usage-limit failure.
fn check_limit_recovery(
    facts: &Facts,
    update: &LimitRecoveryUpdate,
    now: i64,
) -> Result<(), Refusal> {
    let thread = &facts.thread;
    let run = facts.failed_run.as_ref();
    let failure = facts.failure.as_ref();
    let reset_ms = parse_millis(&update.reset_at);
    if update.snooze == Some(true)
        && let Some(reset_ms) = reset_ms
        && reset_ms <= now
    {
        return Err(Refusal::Dispatch(
            "The reset time has passed. Retry the thread manually.".to_owned(),
        ));
    }
    if thread.settled_override() == Some("settled") {
        return Err(Refusal::Dispatch(
            "The thread is settled. Un-settle it to resume at the reset.".to_owned(),
        ));
    }
    let run_at = run
        .and_then(|run| {
            run.get("completedAt")
                .filter(|value| !value.is_null())
                .or_else(|| run.get("requestedAt"))
        })
        .and_then(Value::as_str)
        .and_then(parse_millis);
    if reset_ms.is_none_or(|ms| run_at.is_some_and(|at| ms <= at))
        || thread.archived()
        || run.and_then(|run| run.get("id")).and_then(Value::as_str) != Some(update.run_id.as_str())
        || failure
            .and_then(|failure| failure.get("class"))
            .and_then(Value::as_str)
            != Some("usage_limit")
        || failure
            .and_then(|failure| failure.get("resetAt"))
            .and_then(Value::as_str)
            != Some(update.reset_at.as_str())
        || !facts.work.pending_requests.is_empty()
    {
        return Err(Refusal::Dispatch(
            "The provider limit changed before recovery could be configured.".to_owned(),
        ));
    }
    Ok(())
}

/// The settle refusals that read the thread's runs and requests. Automatic queued runs and
/// questions that take their answer as a message hold nothing back: the settle cancels them.
fn check_settle(
    id: &str,
    facts: &Facts,
    expected_latest_run_id: Option<&str>,
) -> Result<(), Refusal> {
    let work = &facts.work;
    if let Some(expected) = expected_latest_run_id
        && work.latest_run().map(|run| run.id.as_str()) != Some(expected)
    {
        return Err(Refusal::Dispatch(
            "The thread received another run before settlement.".to_owned(),
        ));
    }
    let user_queued = automatic_queued_runs(&facts.queued).len() < facts.queued.len();
    let running = running(work);
    let blocking_request = work.pending_requests.iter().any(|request| {
        request.kind != "user_input" || request.capability.as_deref() != Some("message")
    });
    // Settling detaches the provider session, which ends the work running inside it. It holds
    // for the work auto-settle waits on.
    let awaited = !running && facts.awaited_background_work;
    let blocker = if blocking_request {
        Some("is waiting on an approval or question. Answer it before settling.")
    } else if running {
        Some("is still running. Stop it before settling.")
    } else if user_queued {
        Some("has a queued message. Send it or remove it from the queue before settling.")
    } else if awaited {
        Some(
            "is still running background agents or commands, and settling would end them. \
             Wait for them to finish, or press Stop, then settle.",
        )
    } else {
        None
    };
    if let Some(blocker) = blocker {
        return Err(Refusal::Dispatch(format!("Thread {id} {blocker}")));
    }
    Ok(())
}

/// The snooze refusals; the wake time when none applies.
fn check_snooze(id: &str, facts: &Facts, snoozed_until: &str, now: i64) -> Result<i64, Refusal> {
    let Some(until) = parse_millis(snoozed_until) else {
        return Err(Refusal::Dispatch(format!(
            "Thread {id} snooze wake time {snoozed_until} is not a time tern can read."
        )));
    };
    if until <= now {
        return Err(Refusal::Dispatch(format!(
            "Thread {id} snooze wake time {snoozed_until} is not in the future."
        )));
    }
    if facts
        .work
        .pending_requests
        .iter()
        .any(|request| request.kind != "user_input")
    {
        return Err(Refusal::Dispatch(format!(
            "Thread {id} has a pending approval and cannot be snoozed."
        )));
    }
    // User work waiting behind a usage limit cannot start until the reset or the user acts.
    if !user_queued_runs(&facts.queued).is_empty() && !facts.queue_held {
        return Err(Refusal::Dispatch(format!(
            "Thread {id} has a queued run and cannot be snoozed."
        )));
    }
    Ok(until)
}

/// `planThreadDeletion` for a thread with no work in flight, from its bound sessions and the
/// files it holds, with the thread's own event first and the sessions it detaches last
/// (`SPLICE_AT`).
pub fn deletion(
    thread: &Thread,
    bound_sessions: &[BoundSession],
    attachment_ids: &[String],
    command_id: &str,
    now: i64,
) -> Result<Plan, Refusal> {
    let now_iso = iso(now);
    let mut deleted = thread.clone();
    if !thread.deleted() {
        deleted.set("deletedAt", Value::String(now_iso.clone()));
    }
    deleted.set("titleRegeneration", Value::Null);
    deleted.set("updatedAt", Value::String(now_iso.clone()));
    let mut events = vec![thread_event("thread.deleted", &deleted, &now_iso)?];
    let mut effects = Vec::new();
    // An errored session can still own a reusable live runtime.
    for session in bound_sessions
        .iter()
        .filter(|session| session.status != "stopped")
    {
        events.push(detached_event(
            thread.id(),
            session,
            &now_iso,
            "Thread deleted.",
        ));
        effects.push(detach_effect(command_id, session, "Thread deleted.", true));
    }
    for kind in [
        "scheduled-tasks.cleanup",
        "terminal.cleanup",
        "preview.cleanup",
    ] {
        effects.push(effect(command_id, kind, json!({ "type": kind })));
    }
    if !attachment_ids.is_empty() {
        effects.push(effect(
            command_id,
            "attachment.cleanup",
            json!({ "type": "attachment.cleanup", "attachmentIds": attachment_ids }),
        ));
    }
    effects.push(effect(
        command_id,
        "thread-content.purge",
        json!({ "type": "thread-content.purge" }),
    ));
    Ok(Plan {
        events,
        effects,
        ..Plan::default()
    })
}
