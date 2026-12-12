//! The decisions: what each command does to a thread, ported from `Orchestrator.ts`
//! (`dispatchThreadMutation`, `dispatchThreadVisit`, the
//! `thread.delete` and `thread.archive` cases of `dispatchOnce`) and `ThreadDeletion.ts`
//! (`planThreadDeletion`).
//!
//! A decision reads the projection in the command's transaction and returns the events and
//! effects to commit, or why upstream refuses the command, word for word. Where upstream would
//! change state own mode does not hold yet (files an agent tool rendered, delegated cohorts),
//! the command is not applied and nothing is written; each such case names the PR that brings
//! it. Provider sessions a command detaches get a `provider-session.detached` event and a
//! `provider-session.detach` effect, which releases the bridge's session (`turns`). A delete,
//! archive or unarchive takes the thread's side chats with it (`Cascade`).

use rusqlite::Transaction;
use serde_json::{Map, Value, json};

use super::command::{Command, Kind, LimitRecoveryUpdate};
use super::opens::record_open;
use super::records::{self, Work};
use super::thread::{self, Thread, Unreadable, iso, parse_millis};
use crate::turns::selection::Transition;
use tern_server_projection::shell::rows::{Filter, Location};
use tern_server_projection::shell::schemas::{LIMIT_RECOVERY, MODEL_SELECTION, PULL_REQUEST_LINK};
use tern_server_store::Snapshot;
use tern_server_wire::schema::encode;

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
    pub fn domain(&self) -> crate::turns::write::Domain {
        crate::turns::write::Domain {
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

pub(super) type Decided = Result<Plan, Refusal>;

/// What own mode does not apply yet, with why or the PR that ports it.
pub(crate) fn not_applied(what: &str, why: &str) -> Refusal {
    Refusal::NotApplied(format!("{what} ({why})"))
}

/// What own mode does not apply yet.
pub(crate) fn not_applied_yet(what: &str) -> Refusal {
    Refusal::NotApplied(what.to_owned())
}

pub(super) fn unreadable(_: Unreadable) -> Refusal {
    Refusal::NotApplied("a thread whose stored payload Rust cannot write back exactly".to_owned())
}

/// Reads the thread a command names.
pub(crate) fn load(
    transaction: &Transaction<'_>,
    thread_id: &str,
) -> rusqlite::Result<Result<Thread, Refusal>> {
    Ok(match thread::read(transaction, thread_id)? {
        None => Err(Refusal::Missing),
        Some(thread) => thread.map_err(unreadable),
    })
}

/// The event a thread change commits, with the thread as its payload.
pub(crate) fn thread_event(
    kind: &'static str,
    updated: &Thread,
    now: &str,
) -> Result<Event, Refusal> {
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

fn effect(command: &Command, kind: &str, request: Value) -> Effect {
    Effect {
        id: format!("effect:{}:{kind}", command.command_id),
        request,
    }
}

/// `provider-session.detached` for a session the command detaches from the thread.
pub(crate) fn detached_event(
    thread_id: &str,
    session: &records::BoundSession,
    now: &str,
    reason: &str,
) -> Event {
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
pub(crate) fn detach_effect(
    command_id: &str,
    session: &records::BoundSession,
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
pub(super) fn end_watches(thread: &mut Thread) -> Result<(), Refusal> {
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
pub(crate) fn limit_recovery_with(
    recovery: &Value,
    changes: &[(&str, Value)],
) -> Result<Value, Refusal> {
    let Value::Object(mut recovery) = recovery.clone() else {
        return Err(unreadable(Unreadable));
    };
    for (key, value) in changes {
        recovery.insert((*key).to_owned(), value.clone());
    }
    encode(&LIMIT_RECOVERY, &Value::Object(recovery)).ok_or(unreadable(Unreadable))
}

/// The latest run's completion time as the thread's shell reports it (`getThreadShell`).
fn latest_run_completed_at(
    transaction: &Transaction<'_>,
    thread_id: &str,
) -> rusqlite::Result<Result<Option<i64>, Refusal>> {
    let snapshot = Snapshot::owned(transaction);
    let shells = tern_server_projection::shell::threads(
        &snapshot,
        &Filter {
            thread_id: Some(thread_id),
            location: Location::Any,
            thread_ids: None,
            include_deleted: true,
        },
    )?;
    let Ok(shells) = shells else {
        return Ok(Err(not_applied(
            "a thread whose shell Rust does not read yet",
            "the shell's unported rows",
        )));
    };
    let shell = shells
        .threads
        .iter()
        .chain(&shells.archived_threads)
        .find(|shell| shell["id"].as_str() == Some(thread_id));
    Ok(Ok(shell
        .and_then(|shell| shell["latestRunCompletedAt"].as_str())
        .and_then(parse_millis)))
}

pub fn decide(
    transaction: &Transaction<'_>,
    command: &Command,
    now: i64,
) -> rusqlite::Result<Decided> {
    match &command.kind {
        Kind::Visit {
            visited_at,
            opened,
            search_query,
        } => visit(
            transaction,
            command,
            visited_at,
            *opened,
            search_query.as_deref(),
            now,
        ),
        Kind::Delete { only_if_unused } => delete(transaction, command, *only_if_unused, now),
        Kind::Archive | Kind::Unarchive => archive(transaction, command, now),
        _ => mutate(transaction, command, now),
    }
}

/// The command upstream derives for a side chat its parent's command takes with it.
fn for_side_chat(command: &Command, side_chat: &str) -> Command {
    Command {
        command_id: format!("{}:side-chat:{side_chat}", command.command_id),
        thread_id: side_chat.to_owned(),
        kind: command.kind.clone(),
    }
}

/// The `thread.archive` and `thread.unarchive` case of `dispatchOnce`: side chats live inside
/// their parent, so they follow it. Unarchive restores only the side chats this parent's archive
/// took, not ones archived before it, and archive leaves a side chat still waiting on delegated
/// tasks active.
fn archive(
    transaction: &Transaction<'_>,
    command: &Command,
    now: i64,
) -> rusqlite::Result<Decided> {
    let side_chats = records::live_side_chats(transaction, &command.thread_id)?;
    let archived_at = |thread_id: &str| -> rusqlite::Result<Option<i64>> {
        Ok(thread::read(transaction, thread_id)?
            .and_then(Result::ok)
            .and_then(|thread| thread.millis("archivedAt")))
    };
    let parent_archived_at = archived_at(&command.thread_id)?;
    let mut plan = match mutate(transaction, command, now)? {
        Ok(plan) => plan,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let archiving = matches!(command.kind, Kind::Archive);
    for side_chat in side_chats {
        let side_chat_archived_at = archived_at(&side_chat)?;
        let follows = if archiving {
            side_chat_archived_at.is_none()
        } else {
            side_chat_archived_at
                .zip(parent_archived_at)
                .is_some_and(|(side_chat, parent)| side_chat >= parent)
        };
        if !follows
            || (archiving && records::read(transaction, &side_chat)?.running_delegated_tasks)
        {
            continue;
        }
        let derived = for_side_chat(command, &side_chat);
        match mutate(transaction, &derived, now)? {
            Ok(side_chat_plan) => plan.cascade.push(Cascade {
                command_id: derived.command_id,
                thread_id: derived.thread_id,
                plan: side_chat_plan,
            }),
            Err(refusal) => return Ok(Err(refusal)),
        }
    }
    Ok(Ok(plan))
}

/// `dispatchThreadVisit`.
fn visit(
    transaction: &Transaction<'_>,
    command: &Command,
    visited_at: &str,
    opened: bool,
    search_query: Option<&str>,
    now: i64,
) -> rusqlite::Result<Decided> {
    let thread = match load(transaction, &command.thread_id)? {
        Ok(thread) => thread,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let id = &command.thread_id;
    if thread.deleted() {
        return Ok(Err(Refusal::Dispatch(format!("Thread {id} is deleted."))));
    }
    let Some(visited) = parse_millis(visited_at) else {
        return Ok(Err(Refusal::Dispatch(format!(
            "Thread {id} visit time {visited_at} is not a valid timestamp."
        ))));
    };
    let moves_forward = thread
        .millis("lastVisitedAt")
        .is_none_or(|last| visited > last);
    let opens = opened.then(|| {
        let previous = thread
            .get("opens")
            .map(tern_server_projection::shell::schemas::opens)
            .unwrap_or(Value::Null);
        record_open(&previous, now, search_query)
    });
    if !moves_forward && opens.is_none() {
        return Ok(Ok(Plan::default()));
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
    let projected = match visited_thread.encode() {
        Ok(projected) => projected,
        Err(unread) => return Ok(Err(unreadable(unread))),
    };
    Ok(Ok(Plan {
        events: vec![Event {
            kind: "thread.visit-recorded",
            thread_id: id.clone(),
            provider_instance_id: thread.provider_instance_id().map(str::to_owned),
            occurred_at: iso(now),
            payload,
            thread: Some(projected),
            ..Event::default()
        }],
        ..Plan::default()
    }))
}

/// `dispatchThreadMutation` for the commands own mode applies.
fn mutate(transaction: &Transaction<'_>, command: &Command, now: i64) -> rusqlite::Result<Decided> {
    let thread = match load(transaction, &command.thread_id)? {
        Ok(thread) => thread,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let id = &command.thread_id;
    let dispatch = |cause: String| Ok(Err(Refusal::Dispatch(cause)));
    if thread.deleted() {
        return dispatch(format!("Thread {id} is deleted."));
    }
    let work = records::read(transaction, id)?;
    let kind = &command.kind;
    if matches!(kind, Kind::Archive) && thread.archived() {
        return dispatch(format!("Thread {id} is already archived."));
    }
    if matches!(kind, Kind::Archive) && work.running_delegated_tasks {
        return dispatch(format!(
            "Thread {id} has running delegated tasks. Wait for them or cancel them before archiving."
        ));
    }
    if matches!(kind, Kind::Unarchive) && !thread.archived() {
        return dispatch(format!("Thread {id} is not archived."));
    }
    let blocked_while_archived = matches!(
        kind,
        Kind::Settle { .. }
            | Kind::Unsettle { .. }
            | Kind::Snooze { .. }
            | Kind::Unsnooze
            | Kind::Pin { .. }
            | Kind::Unpin
            | Kind::PinReorder { .. }
            | Kind::ActiveReorder { .. }
    );
    if blocked_while_archived && thread.archived() {
        return dispatch(format!("Thread {id} is archived."));
    }
    if matches!(kind, Kind::PinReorder { .. }) && !thread.has("pinnedAt") {
        return dispatch(format!(
            "Thread {id} is not pinned and cannot be reordered."
        ));
    }
    if matches!(kind, Kind::ActiveReorder { .. })
        && (thread.has("pinnedAt") || thread.settled_override() == Some("settled"))
    {
        return dispatch(format!(
            "Thread {id} is not active and cannot be reordered."
        ));
    }
    if let Kind::Settle {
        expected_latest_run_id,
        ..
    } = kind
        && let Err(refusal) = check_settle(
            transaction,
            id,
            &work,
            thread.text("activeProviderThreadId"),
            expected_latest_run_id.as_deref(),
        )?
    {
        return Ok(Err(refusal));
    }
    if let Kind::MetadataUpdate {
        limit_recovery: Some(Some(update)),
        ..
    } = kind
        && let Err(refusal) = check_limit_recovery(transaction, id, &thread, &work, update, now)?
    {
        return Ok(Err(refusal));
    }
    // Archive and settle detach every session bound to the thread, and a runtime mode change
    // the ones that cannot switch in place.
    if let Kind::ModelSelectionSet {
        plan,
        expected_selection,
        ..
    } = kind
    {
        if let Some(expected) = expected_selection
            && thread
                .get("modelSelection")
                .and_then(|current| encode(&MODEL_SELECTION, current))
                .as_ref()
                != Some(expected)
        {
            return Ok(Err(Refusal::Dispatch(
                "The thread's model selection changed. Read it and retry.".to_owned(),
            )));
        }
        let Some(plan) = plan else {
            return Ok(Err(not_applied(
                "a model selection the provider did not plan",
                "PR 9a-3",
            )));
        };
        if let Some(instance) = &plan.missing_adapter {
            return Ok(Err(Refusal::Caused {
                name: "OrchestratorProviderAdapterError",
                message: format!(
                    "Provider adapter failed while dispatching orchestration command {}.",
                    command.command_id
                ),
                cause: json!({
                    "name": "ProviderAdapterRegistryLookupError",
                    "message": format!(
                        "No orchestration provider adapter is registered for {instance}."
                    ),
                }),
            }));
        }
        match &plan.transition {
            Transition::Reject(reason) => {
                return Ok(Err(not_applied(
                    &format!("a model change the provider refuses: {reason}"),
                    "the provider switch errors are not ported",
                )));
            }
            // No adapter plans this for its own instance today.
            Transition::CreateWithHandoff if plan.has_current && !plan.instance_changed => {
                return Ok(Err(not_applied(
                    "a model change that hands the conversation to a new provider thread",
                    "no provider adapter plans it",
                )));
            }
            _ => {}
        }
        if (plan.instance_changed || !plan.release.is_empty())
            && work.runs.iter().any(|run| {
                matches!(
                    run.status.as_str(),
                    "preparing" | "starting" | "running" | "waiting"
                )
            })
        {
            return Ok(Err(Refusal::Failed {
                name: "OrchestratorProviderSelectionBusyError",
                message: format!(
                    "Thread {id} has an active turn. Wait for it to finish, then retry the provider selection change."
                ),
            }));
        }
    }
    let detached: Vec<records::BoundSession> = match kind {
        Kind::ModelSelectionSet {
            plan: Some(plan), ..
        } => records::bound_sessions(transaction, id)?
            .into_iter()
            .filter(|session| plan.release.contains(&session.id))
            .collect(),
        Kind::Archive | Kind::Settle { .. } => records::bound_sessions(transaction, id)?,
        Kind::RuntimeModeSet { .. } => records::bound_sessions(transaction, id)?
            .into_iter()
            .filter(|session| !session.switches_runtime_mode)
            .collect(),
        _ => Vec::new(),
    }
    .into_iter()
    .filter(|session| session.status != "stopped" && session.status != "error")
    .collect();
    // Upstream asks the live session whether background work would end; own mode reads the
    // projection's, which the bridge's sessions report.
    if matches!(
        kind,
        Kind::RuntimeModeSet { .. } | Kind::ModelSelectionSet { .. }
    ) && !detached.is_empty()
        && work.background_work
    {
        return Ok(Err(not_applied_yet(
            "detaching a session that runs background work",
        )));
    }
    let now_iso = iso(now);
    let mut snoozed_until = None;
    if let Kind::Snooze {
        snoozed_until: until,
    } = kind
    {
        match check_snooze(transaction, id, &work, until, now)? {
            Ok(until) => snoozed_until = Some(until),
            Err(refusal) => return Ok(Err(refusal)),
        }
    }
    let mut restored_unsettled_at = None;
    if let Kind::Unsettle {
        restore_unsettled_at: Some(restore),
    } = kind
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
    if matches!(kind, Kind::MarkUnread) {
        match latest_run_completed_at(transaction, id)? {
            Err(refusal) => return Ok(Err(refusal)),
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
    let event_kind = match kind {
        Kind::Archive => {
            updated.set("archivedAt", now_value.clone());
            updated.set("titleRegeneration", Value::Null);
            updated.set("guestShare", Value::Null);
            if let Err(refusal) = end_watches(&mut updated) {
                return Ok(Err(refusal));
            }
            keep_undefined("pullRequests");
            updated.set("updatedAt", now_value.clone());
            "thread.archived"
        }
        Kind::Unarchive => {
            updated.set("archivedAt", Value::Null);
            updated.set("updatedAt", now_value.clone());
            "thread.unarchived"
        }
        Kind::Settle { settled_at, .. } => {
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
                match limit_recovery_with(
                    recovery,
                    &[("autoResume", json!(false)), ("snooze", json!(false))],
                ) {
                    Ok(recovery) => updated.set("limitRecovery", recovery),
                    Err(refusal) => return Ok(Err(refusal)),
                }
            }
            if let Err(refusal) = end_watches(&mut updated) {
                return Ok(Err(refusal));
            }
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
        Kind::Unsettle { .. } => {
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
        Kind::Snooze { .. } => {
            updated.set(
                "snoozedUntil",
                Value::String(iso(snoozed_until.unwrap_or(now))),
            );
            let recovery = match thread.get("limitRecovery").filter(|value| truthy(value)) {
                Some(recovery) => {
                    match limit_recovery_with(recovery, &[("snooze", json!(false))]) {
                        Ok(recovery) => recovery,
                        Err(refusal) => return Ok(Err(refusal)),
                    }
                }
                None => Value::Null,
            };
            updated.set("limitRecovery", recovery);
            updated.set("snoozedAt", now_value.clone());
            updated.set("updatedAt", now_value.clone());
            "thread.snoozed"
        }
        Kind::Unsnooze => {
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
        Kind::Pin { order_key } => {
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
        Kind::Unpin => {
            let already_unpinned = !thread.has("pinnedAt");
            updated.set("pinnedAt", Value::Null);
            updated.set("pinOrderKey", Value::Null);
            if !already_unpinned {
                updated.set("updatedAt", now_value.clone());
            }
            "thread.unpinned"
        }
        Kind::PinReorder { order_key } => {
            let unchanged = thread.text("pinOrderKey") == Some(order_key.as_str());
            updated.set("pinOrderKey", json!(order_key));
            if !unchanged {
                updated.set("updatedAt", now_value.clone());
            }
            "thread.pin-reordered"
        }
        Kind::ActiveReorder { order_key } => {
            updated.set("activeOrderKey", json!(order_key));
            "thread.active-reordered"
        }
        Kind::MarkUnread => {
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
        Kind::MetadataUpdate {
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
                    Some(update) => {
                        let previous = old_recovery.as_ref().filter(|prev| {
                            prev.get("runId").and_then(Value::as_str)
                                == Some(update.run_id.as_str())
                                && prev.get("resetAt").and_then(Value::as_str)
                                    == Some(update.reset_at.as_str())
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
                        match encode(
                            &LIMIT_RECOVERY,
                            &json!({
                                "requestId": command.command_id,
                                "runId": update.run_id,
                                "resetAt": update.reset_at,
                                "autoResume": auto_resume,
                                "snooze": snooze,
                            }),
                        ) {
                            Some(encoded) => encoded,
                            None => return Ok(Err(unreadable(Unreadable))),
                        }
                    }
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
                    json!({ "requestId": command.command_id, "startedAt": now_iso }),
                );
            } else if *regenerate_title == Some(false) || title.is_some() {
                updated.set("titleRegeneration", Value::Null);
            }
            updated.set("updatedAt", now_value.clone());
            "thread.metadata-updated"
        }
        Kind::RuntimeModeSet { runtime_mode } => {
            updated.set("runtimeMode", json!(runtime_mode));
            updated.set("updatedAt", now_value.clone());
            "thread.runtime-mode-updated"
        }
        Kind::InteractionModeSet { interaction_mode } => {
            updated.set("interactionMode", json!(interaction_mode));
            updated.set("updatedAt", now_value.clone());
            "thread.interaction-mode-updated"
        }
        Kind::ModelSelectionSet {
            model_selection, ..
        } => {
            let switched = thread.provider_instance_id() != model_selection["instanceId"].as_str();
            updated.set("providerInstanceId", model_selection["instanceId"].clone());
            updated.set("modelSelection", model_selection.clone());
            updated.set("updatedAt", now_value.clone());
            if switched {
                "thread.provider-switched"
            } else {
                "thread.model-selection-updated"
            }
        }
        Kind::Visit { .. }
        | Kind::Delete { .. }
        | Kind::Create(_)
        | Kind::Message(_)
        | Kind::RuntimeRequestRespond { .. }
        | Kind::Stop { .. }
        | Kind::InterruptRun { .. }
        | Kind::SubagentStop { .. }
        | Kind::QueueResume { .. }
        | Kind::QueuedRunCancel { .. }
        | Kind::PromoteToSteer { .. }
        | Kind::CheckpointRollback { .. }
        | Kind::RollbackFail { .. }
        | Kind::QueuedRunEdit { .. }
        | Kind::BackgroundWorkSettle { .. }
        | Kind::DeliveryFail { .. }
        | Kind::AutoSettle { .. }
        | Kind::PullRequestWatch(_)
        | Kind::PullRequestWatchSync(_)
        | Kind::PullRequestWatchChecksReopen
        | Kind::PullRequestLinkSync(_)
        | Kind::Fork(_) => {
            unreachable!("decided elsewhere")
        }
    };
    let mut event = match thread_event(event_kind, &updated, &now_iso) {
        Ok(event) => event,
        Err(refusal) => return Ok(Err(refusal)),
    };
    event.undefined = undefined;
    let mut plan = Plan {
        events: vec![event],
        ..Plan::default()
    };
    if let Kind::Archive = kind {
        // Archive cancels queued and preparing runs and disposes delegated cohorts.
        plan.events.extend(super::control::archive_cancellation(
            transaction,
            id,
            &now_iso,
        )?);
        if work.cohorts() {
            let runs = super::delegation::completion::runs_after(transaction, id, &plan.events)?;
            super::delegation::completion::dispose_cohorts(
                transaction,
                id,
                &runs,
                super::delegation::completion::Disposal::Archive,
                &now_iso,
                &mut plan.events,
            )?;
        }
        // Ending a guest share releases the files its waiting messages hold.
        if thread.has("guestShare") {
            return Ok(Err(not_applied(
                "ending a thread's guest share",
                "guest links are not ported",
            )));
        }
    }
    if matches!(kind, Kind::Archive | Kind::Settle { .. }) && work.pending_link_requests {
        return Ok(Err(not_applied(
            "closing a thread's pending link requests",
            "PR 13",
        )));
    }
    // A running turn whose session can take the new selection gets it now; otherwise its next
    // turn does.
    if let Kind::ModelSelectionSet {
        model_selection,
        plan: Some(selection),
        ..
    } = kind
        && !selection.instance_changed
        && selection.release.is_empty()
        && let Some((provider_session_id, provider_thread_id)) =
            records::running_turn_session(transaction, id)?
        && selection.applies_in_session.contains(&provider_session_id)
    {
        plan.effects.push(effect(
            command,
            "provider-session.apply-model-selection",
            json!({
                "type": "provider-session.apply-model-selection",
                "providerSessionId": provider_session_id,
                "providerThreadId": provider_thread_id,
                "modelSelection": model_selection,
            }),
        ));
    }
    if matches!(kind, Kind::MetadataUpdate { title: Some(_), .. })
        && updated.text("title") != thread.text("title")
    {
        let title = updated.text("title").unwrap_or_default();
        plan.effects.push(effect(
            command,
            "provider-session.apply-thread-title",
            json!({ "type": "provider-session.apply-thread-title", "title": title }),
        ));
    }
    if matches!(
        kind,
        Kind::MetadataUpdate {
            regenerate_title: Some(true),
            ..
        }
    ) {
        plan.effects.push(effect(
            command,
            "thread-title.generate",
            json!({ "type": "thread-title.generate", "kind": { "type": "regenerate" } }),
        ));
    }
    let reason = match kind {
        Kind::Archive => "Thread archived.",
        Kind::Settle { .. } => "Thread settled.",
        Kind::RuntimeModeSet { .. } => "Runtime mode changed.",
        _ => "Provider or model selection changed.",
    };
    for session in &detached {
        plan.events
            .push(detached_event(id, session, &now_iso, reason));
        plan.effects.push(detach_effect(
            &command.command_id,
            session,
            reason,
            matches!(kind, Kind::Archive),
        ));
    }
    if let Kind::Archive = kind {
        plan.effects.push(effect(
            command,
            "terminal.cleanup",
            json!({ "type": "terminal.cleanup" }),
        ));
    }
    Ok(Ok(plan))
}

/// Validates `thread.metadata.update` with `limitRecovery` against the latest executed run's
/// usage-limit failure.
fn check_limit_recovery(
    transaction: &Transaction<'_>,
    id: &str,
    thread: &Thread,
    work: &Work,
    update: &LimitRecoveryUpdate,
    now: i64,
) -> rusqlite::Result<Result<(), Refusal>> {
    let runs = super::control::runs(transaction, id)?;
    let run = super::control::latest_executed(&runs)
        .filter(|run| run.get("status").and_then(Value::as_str) == Some("failed"));
    let failure = match run {
        Some(run) => super::control::root_failure(transaction, run)?,
        None => None,
    };
    let reset_ms = parse_millis(&update.reset_at);
    if update.snooze == Some(true)
        && let Some(reset_ms) = reset_ms
        && reset_ms <= now
    {
        return Ok(Err(Refusal::Dispatch(
            "The reset time has passed. Retry the thread manually.".to_owned(),
        )));
    }
    if thread.settled_override() == Some("settled") {
        return Ok(Err(Refusal::Dispatch(
            "The thread is settled. Un-settle it to resume at the reset.".to_owned(),
        )));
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
            .as_ref()
            .and_then(|failure| failure.get("class"))
            .and_then(Value::as_str)
            != Some("usage_limit")
        || failure
            .as_ref()
            .and_then(|failure| failure.get("resetAt"))
            .and_then(Value::as_str)
            != Some(update.reset_at.as_str())
        || !work.pending_requests.is_empty()
    {
        return Ok(Err(Refusal::Dispatch(
            "The provider limit changed before recovery could be configured.".to_owned(),
        )));
    }
    Ok(Ok(()))
}

/// A JavaScript truthy check for a stored object field.
fn truthy(value: &Value) -> bool {
    !value.is_null() && value != &Value::Bool(false)
}

/// The settle refusals that read the thread's runs and requests.
fn check_settle(
    transaction: &Transaction<'_>,
    id: &str,
    work: &Work,
    active_provider_thread_id: Option<&str>,
    expected_latest_run_id: Option<&str>,
) -> rusqlite::Result<Result<(), Refusal>> {
    if let Some(expected) = expected_latest_run_id
        && work.latest_run().map(|run| run.id.as_str()) != Some(expected)
    {
        return Ok(Err(Refusal::Dispatch(
            "The thread received another run before settlement.".to_owned(),
        )));
    }
    let mut automatic_queued = 0;
    let mut user_queued = false;
    for run in work.runs.iter().filter(|run| run.status == "queued") {
        let message = match &run.user_message_id {
            Some(message_id) => records::message(transaction, id, message_id)?,
            None => None,
        };
        let automatic = message
            .is_some_and(|message| message.user && (!message.created_by_user || message.automatic));
        if automatic {
            automatic_queued += 1;
        } else {
            user_queued = true;
        }
    }
    let running = work.runs.iter().any(|run| {
        matches!(
            run.status.as_str(),
            "preparing" | "starting" | "running" | "waiting"
        )
    });
    let blocking_request = work.pending_requests.iter().any(|request| {
        request.kind != "user_input" || request.capability.as_deref() != Some("message")
    });
    // Settling detaches the provider session, which ends the work running inside it. It holds
    // for the work auto-settle waits on.
    let awaited = !running
        && records::awaited_background_work(
            transaction,
            id,
            active_provider_thread_id,
            &work.runs,
        )?;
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
        return Ok(Err(Refusal::Dispatch(format!("Thread {id} {blocker}"))));
    }
    if automatic_queued > 0 || !work.pending_requests.is_empty() {
        return Ok(Err(not_applied_yet(
            "settling a thread with automatic queued runs or open questions",
        )));
    }
    Ok(Ok(()))
}

/// The snooze refusals; the wake time when none applies.
fn check_snooze(
    transaction: &Transaction<'_>,
    id: &str,
    work: &Work,
    snoozed_until: &str,
    now: i64,
) -> rusqlite::Result<Result<i64, Refusal>> {
    let until = match parse_millis(snoozed_until) {
        Some(until) if until > now => until,
        _ => {
            return Ok(Err(Refusal::Dispatch(format!(
                "Thread {id} snooze wake time {snoozed_until} is not in the future."
            ))));
        }
    };
    if work
        .pending_requests
        .iter()
        .any(|request| request.kind != "user_input")
    {
        return Ok(Err(Refusal::Dispatch(format!(
            "Thread {id} has a pending approval and cannot be snoozed."
        ))));
    }
    let mut user_runs = Vec::new();
    for run in work.runs.iter().filter(|run| run.status == "queued") {
        let automatic = match &run.user_message_id {
            Some(message_id) => records::message(transaction, id, message_id)?
                .is_some_and(|message| message.automatic),
            None => false,
        };
        if !automatic {
            user_runs.push(run.id.as_str());
        }
    }
    if user_runs.is_empty() {
        return Ok(Ok(until));
    }
    // User work waiting behind a usage limit cannot start until the reset or the user acts.
    let runs = super::control::runs(transaction, id)?;
    let mut held = super::control::latest_executed(&runs)
        .is_some_and(|run| run.get("status") == Some(&json!("failed")));
    for queued in runs.iter().filter(|run| {
        run.get("id")
            .and_then(Value::as_str)
            .is_some_and(|run_id| user_runs.contains(&run_id))
    }) {
        if !held {
            break;
        }
        let instance = queued.get("providerInstanceId").and_then(Value::as_str);
        held = super::control::usage_limit_holds_queue(transaction, id, &runs, instance)?;
    }
    if !held {
        return Ok(Err(Refusal::Dispatch(format!(
            "Thread {id} has a queued run and cannot be snoozed."
        ))));
    }
    Ok(Ok(until))
}

/// The `thread.delete` case of `dispatchOnce` and `planThreadDeletion`.
fn delete(
    transaction: &Transaction<'_>,
    command: &Command,
    only_if_unused: bool,
    now: i64,
) -> rusqlite::Result<Decided> {
    let thread = match load(transaction, &command.thread_id)? {
        Ok(thread) => thread,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let work = records::read(transaction, &command.thread_id)?;
    if only_if_unused {
        let messages: bool = transaction
            .prepare_cached(
                "SELECT EXISTS (SELECT 1 FROM orchestration_v2_projection_messages \
                 WHERE thread_id = ?1)",
            )?
            .query_row([&command.thread_id], |row| row.get(0))?;
        if !work.runs.is_empty() || messages {
            return Ok(Ok(Plan::default()));
        }
    }
    let side_chats = records::live_side_chats(transaction, &command.thread_id)?;
    let mut plan = match plan_deletion(transaction, &thread, &work, &command.command_id, now)? {
        Ok(plan) => plan,
        Err(refusal) => return Ok(Err(refusal)),
    };
    // Side chats live inside their parent, so deleting it takes them too.
    for side_chat in side_chats {
        let derived = for_side_chat(command, &side_chat);
        let side_chat_thread = match load(transaction, &side_chat)? {
            Ok(thread) => thread,
            Err(refusal) => return Ok(Err(refusal)),
        };
        let side_chat_work = records::read(transaction, &side_chat)?;
        match plan_deletion(
            transaction,
            &side_chat_thread,
            &side_chat_work,
            &derived.command_id,
            now,
        )? {
            Ok(side_chat_plan) => plan.cascade.push(Cascade {
                command_id: derived.command_id,
                thread_id: derived.thread_id,
                plan: side_chat_plan,
            }),
            Err(refusal) => return Ok(Err(refusal)),
        }
    }
    // A continuation would hold off the purge, and a late title would bring text back.
    plan.cancel_unsettled = Some((
        &["provider-runtime.continue", "thread-title.generate"],
        "Thread deleted.".to_owned(),
    ));
    Ok(Ok(plan))
}

/// `planThreadDeletion` for a thread with no work in flight; the project delete runs it too.
pub fn plan_deletion(
    transaction: &Transaction<'_>,
    thread: &Thread,
    work: &Work,
    command_id: &str,
    now: i64,
) -> rusqlite::Result<Decided> {
    let attachment_ids = match records::attachment_ids(transaction, thread.id())? {
        records::Attachments::Ids(ids) => ids,
        records::Attachments::NotApplied(what, pr) => return Ok(Err(not_applied(what, pr))),
    };
    // An errored session can still own a reusable live runtime.
    let sessions: Vec<records::BoundSession> = records::bound_sessions(transaction, thread.id())?
        .into_iter()
        .filter(|session| session.status != "stopped")
        .collect();
    let now_iso = iso(now);
    let mut deleted = thread.clone();
    if !thread.deleted() {
        deleted.set("deletedAt", Value::String(now_iso.clone()));
    }
    deleted.set("titleRegeneration", Value::Null);
    deleted.set("updatedAt", Value::String(now_iso.clone()));
    let event = match thread_event("thread.deleted", &deleted, &now_iso) {
        Ok(event) => event,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let effect = |kind: &str, request: Value| Effect {
        id: format!("effect:{command_id}:{kind}"),
        request,
    };
    let mut events = vec![event];
    events.extend(super::control::deletion_cancellation(
        transaction,
        thread.id(),
        &now_iso,
    )?);
    // Its delegated tasks' results go nowhere now; the projected cancellation keeps a disposed
    // cohort from reviving its run.
    if work.cohorts() {
        let runs = super::delegation::completion::runs_after(transaction, thread.id(), &events)?;
        super::delegation::completion::dispose_cohorts(
            transaction,
            thread.id(),
            &runs,
            super::delegation::completion::Disposal::Delete,
            &now_iso,
            &mut events,
        )?;
    }
    let mut effects = Vec::new();
    for session in &sessions {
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
        effects.push(effect(kind, json!({ "type": kind })));
    }
    if !attachment_ids.is_empty() {
        effects.push(effect(
            "attachment.cleanup",
            json!({ "type": "attachment.cleanup", "attachmentIds": attachment_ids }),
        ));
    }
    effects.push(effect(
        "thread-content.purge",
        json!({ "type": "thread-content.purge" }),
    ));
    Ok(Ok(Plan {
        events,
        effects,
        ..Plan::default()
    }))
}
