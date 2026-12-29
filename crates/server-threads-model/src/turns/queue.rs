//! What starting the next queued run decides, ported from `startNextQueuedRun`,
//! `queuedRunsInDeliveryOrder` and `releaseUnattendedHolds` in `Orchestrator.ts`, from the rows
//! `tern-server-threads`' `turns::queue` reads: which run is next (`delivery_order`, `next`),
//! which held runs a completed run releases (`held`, `releases`, `unattended`, `released`), which
//! wake has nothing left to deliver (`stranded`), what own mode leaves queued (`refusal`,
//! `provider_thread_refusal`), when a failure holds the queue (`failed_run`, `reads_failure`,
//! `holds`, `held_events`), the model it starts on and what its change needs
//! (`model_selection`, `selection`), where it goes in the transcript (`newer_runs`,
//! `run_ordinal`), the provider thread it starts on (`provider_thread`, `reserves`), what it takes
//! along when the thread moved on while it waited (`reusable`, `moved`), and what a start writes
//! (`Start`, `starting_thread`, `item`, `released_sessions`, `continues`, `agent_message`,
//! `delivery_ended_run`, `starting_run`, `drops_fork`, `Starting`, `events`, `effects`).
//!
//! What reads the store stays there, in the order and behind the checks it was read before: the
//! thread, its runs and their messages, the wakes it cancels or rebuilds, whether Stop reached a
//! run, the usage limit, the root failure, the thread's change of model, the provider threads,
//! the folders, the sessions and the fork transfer, with the ids it allocates.

use serde_json::{Map, Value, json};
use tern_server_projection_model::composer_context;

use crate::threads::control::{latest_executed, scheduled};
use crate::threads::decide::{detach_effect, detached_event};
use crate::threads::plan::Effect;
use crate::threads::work::BoundSession;
use crate::turns::domain::Domain;
use crate::turns::fork::superseded;
use crate::turns::intake::{item_with_sender, notification_item, previous_work_started_at};
use crate::turns::schemas::{self, RUN, ordered};
use crate::turns::selection::{Plan, Transition, selections_equal};

type Record = Map<String, Value>;

/// Why a fresh run detaches the session it leaves.
pub const FRESH_CONTEXT_DETACH_REASON: &str = "Started a fresh session.";

/// Why the queue is looked at.
#[derive(Debug, Clone, Default)]
pub struct Options {
    /// `queued-run.start`'s run.
    pub queued_run_id: Option<String>,
    /// The run that just ended, when it failed.
    pub failed_run_id: Option<String>,
    /// The latest run ended, as its run-end reaction would see it.
    pub latest_run_ended: bool,
    /// The plan of a queued run's model change, made before asking again.
    pub selection: Option<PreparedSelection>,
    /// The run whose end starts the queue (`endedRunId`).
    pub ended_run_id: Option<String>,
}

/// The plan of the model change a queued run starts with.
#[derive(Debug, Clone)]
pub struct PreparedSelection {
    pub run_id: String,
    pub target: Value,
    pub plan: Plan,
}

fn text<'a>(payload: &'a Record, key: &str) -> Option<&'a str> {
    payload.get(key).and_then(Value::as_str)
}

fn ordinal(run: &Record) -> i64 {
    run.get("ordinal").and_then(Value::as_i64).unwrap_or(0)
}

fn is_held(run: &Record) -> bool {
    run.get("queueHeld") == Some(&json!(true))
}

/// `queuedRunsInDeliveryOrder` for a queue of user messages: by queue position, then ordinal.
pub fn delivery_order(runs: &[Record]) -> Vec<&Record> {
    let mut queued: Vec<&Record> = runs
        .iter()
        .filter(|run| text(run, "status") == Some("queued"))
        .collect();
    queued.sort_by_key(|run| {
        (
            run.get("queuePosition")
                .and_then(Value::as_i64)
                .unwrap_or_else(|| ordinal(run)),
            ordinal(run),
        )
    });
    queued
}

/// The index of the run the queue starts: `queued_run_id` while it is queued, without one the
/// first run in delivery order that is not held.
pub fn next(runs: &[Record], queued_run_id: Option<&str>) -> Option<usize> {
    let found = match queued_run_id {
        Some(id) => runs
            .iter()
            .find(|run| text(run, "id") == Some(id) && text(run, "status") == Some("queued")),
        None => delivery_order(runs).into_iter().find(|run| !is_held(run)),
    };
    found.and_then(|found| runs.iter().position(|run| std::ptr::eq(run, found)))
}

/// A domain event the server writes on its own, under `instance`.
pub fn system_event(
    kind: &'static str,
    thread_id: &str,
    run_id: Option<&str>,
    node_id: Option<&str>,
    instance: &str,
    now: &str,
    payload: Record,
) -> Domain {
    Domain {
        kind,
        thread_id: thread_id.to_owned(),
        run_id: run_id.map(str::to_owned),
        node_id: node_id.map(str::to_owned),
        provider_instance_id: Some(instance.to_owned()),
        occurred_at: now.to_owned(),
        payload,
        ..Domain::default()
    }
}

fn run_update(run: &Record, thread_id: &str, now: &str, held: bool) -> Domain {
    system_event(
        "run.updated",
        thread_id,
        text(run, "id"),
        None,
        text(run, "providerInstanceId").unwrap_or_default(),
        now,
        schemas::with(run, &[("queueHeld", json!(held))], RUN),
    )
}

/// The queued runs that are held.
pub fn held(runs: &[Record]) -> Vec<&Record> {
    runs.iter()
        .filter(|run| text(run, "status") == Some("queued") && is_held(run))
        .collect()
}

/// Whether `completed_run_id` completing may release the held runs: some are held, and it is the
/// thread's newest run. Whether Stop reached it is read only then.
pub fn releases(runs: &[Record], held: &[&Record], completed_run_id: &str) -> bool {
    !held.is_empty()
        && latest_executed(runs).and_then(|run| text(run, "id")) == Some(completed_run_id)
}

/// Whether nobody reviews a held run's message: a scheduled task's or an agent's.
pub fn unattended(message: Option<&Record>) -> bool {
    message.is_some_and(|message| {
        text(message, "createdBy") != Some("user")
            || message
                .get("scheduledTaskId")
                .is_some_and(|task| !task.is_null())
    })
}

/// The update that releases a held run.
pub fn released(run: &Record, thread_id: &str, now: &str) -> Domain {
    run_update(run, thread_id, now, false)
}

/// Why own mode leaves a queued run with its message queued before reading more: a guest's
/// message, or a requested result (the orchestration tools, not ported).
pub fn refusal(message: &Record, stored: &Record) -> Option<&'static str> {
    if message
        .get("context")
        .is_some_and(|context| context.get("guest").is_some())
    {
        return Some("a guest's message");
    }
    if stored.contains_key("outputSchema") {
        return Some("a requested result (the orchestration tools, not ported)");
    }
    None
}

/// Whether a queued wake has nothing left to deliver. The provider's own session made it
/// (`isBufferedProviderNotification`) and starting it replays what that session did after its
/// turn, so once the thread's `conversation` is another provider thread than the one it queued
/// on, no session holds what it would show.
pub fn stranded(message: &Record, stored: &Record, conversation: Option<&Record>) -> bool {
    text(message, "createdBy") == Some("agent")
        && text(message, "creationSource") == Some("provider")
        && conversation.is_some_and(|conversation| {
            text(conversation, "id") != text(stored, "providerThreadId")
        })
}

/// The model a queued run starts on: the thread's when it follows the thread, else its own.
pub fn model_selection(thread_selection: &Value, stored: &Record, follows: bool) -> Value {
    if follows {
        thread_selection.clone()
    } else {
        stored.get("modelSelection").cloned().unwrap_or(Value::Null)
    }
}

/// The run whose failure may hold the queue: the newest run when the latest run ended and it
/// failed, else the one the caller names.
pub fn failed_run(latest: Option<&Record>, options: &Options) -> Option<String> {
    if options.latest_run_ended {
        latest
            .filter(|run| text(run, "status") == Some("failed"))
            .and_then(|run| text(run, "id"))
            .map(str::to_owned)
    } else {
        options.failed_run_id.clone()
    }
}

/// Whether the root failure is read: only of the newest run, when it is the failed one.
pub fn reads_failure(latest: Option<&Record>, failed: Option<&str>) -> bool {
    matches!((latest, failed), (Some(latest), Some(failed)) if text(latest, "id") == Some(failed))
}

/// The `code` of the failure of a run the server broke off itself, by a panic of its own.
pub const SERVER_FAILED: &str = "server_internal_error";

/// The class of a root failure that may hold the queue. One of the server's own says nothing of
/// the provider, so the messages behind it go out.
pub fn holding_class(failure: &Record) -> Option<&str> {
    text(failure, "class").filter(|_| text(failure, "code") != Some(SERVER_FAILED))
}

/// Whether a failure holds the queue: a provider that failed other than on the request's shape
/// would fail every waiting message on the same instance too.
pub fn holds(failure_class: Option<&str>, latest: Option<&Record>, instance: &str) -> bool {
    failure_class.is_some_and(|class| class != "validation_error")
        && latest.and_then(|run| text(run, "providerInstanceId")) == Some(instance)
}

/// The updates that hold every queued run.
pub fn held_events(runs: &[Record], thread_id: &str, now: &str) -> Vec<Domain> {
    runs.iter()
        .filter(|run| text(run, "status") == Some("queued"))
        .map(|run| run_update(run, thread_id, now, true))
        .collect()
}

/// What a queued run's change of model needs (`startNextQueuedRun`'s switch plan).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Selection {
    /// The run starts on the thread's model.
    Unchanged,
    /// The change is planned through the bridge first.
    Prepare,
    /// The thread takes the run's model as it starts.
    Apply,
    /// The run stays queued, for this reason.
    Leave(String),
}

/// What a queued run's change of model needs: only a change on the thread's own instance whose
/// plan, made for this run and this model, keeps or switches the session, or starts the next one
/// on it.
pub fn selection(
    thread_selection: &Value,
    model_selection: &Value,
    prepared: Option<&PreparedSelection>,
    run_id: &str,
) -> Selection {
    if selections_equal(thread_selection, model_selection) {
        return Selection::Unchanged;
    }
    if thread_selection["instanceId"] != model_selection["instanceId"] {
        return Selection::Leave("a queued run for another provider instance".to_owned());
    }
    let Some(prepared) = prepared.filter(|prepared| {
        prepared.run_id == run_id && selections_equal(&prepared.target, model_selection)
    }) else {
        return Selection::Prepare;
    };
    match &prepared.plan.transition {
        Transition::Reuse | Transition::SwitchModelInSession => Selection::Apply,
        // No session or native conversation yet: the next session starts on the new model.
        Transition::CreateWithHandoff
            if !prepared.plan.instance_changed && prepared.plan.release.is_empty() =>
        {
            Selection::Apply
        }
        Transition::Reject(reason) => {
            Selection::Leave(format!("its model change was rejected: {reason}"))
        }
        _ => Selection::Leave("a queued run whose model change restarts the session".to_owned()),
    }
}

/// The runs that started while `stored` waited, whose messages may go ahead of it.
pub fn newer_runs<'a>(runs: &'a [Record], stored: &Record) -> Vec<&'a str> {
    runs.iter()
        .filter(|run| text(run, "status") != Some("queued") && ordinal(run) > ordinal(stored))
        .filter_map(|run| text(run, "id"))
        .collect()
}

/// The run's place: after every run when one that started while it waited went first in the
/// transcript, else its own.
pub fn run_ordinal(runs: &[Record], stored: &Record, started_ahead: bool) -> i64 {
    if started_ahead {
        runs.iter().map(ordinal).max().unwrap_or(0) + 1
    } else {
        ordinal(stored)
    }
}

/// The provider thread a queued run starts on: a fresh run's the one its queue reserved, any
/// other's the conversation the thread follows now (`active`, read only for a run that is not
/// fresh) when it follows the thread, else the one it queued on.
pub fn provider_thread(
    fresh: bool,
    follows: bool,
    stored_thread: Option<Record>,
    active: Option<Record>,
) -> Option<Record> {
    match active {
        Some(active) if !fresh && follows => Some(active),
        _ => stored_thread,
    }
}

fn on_instance(provider_thread: &Record, instance: &str) -> bool {
    text(provider_thread, "providerInstanceId") == Some(instance)
}

/// Whether a fresh run still starts on the provider thread its queue reserved: it is on
/// `instance`, and no run or native conversation took it. Any other starts a new one.
pub fn reserves(provider_thread: &Record, instance: &str) -> bool {
    on_instance(provider_thread, instance)
        && ["firstRunOrdinal", "nativeThreadRef"]
            .iter()
            .all(|key| provider_thread.get(*key).is_none_or(Value::is_null))
}

/// Why the provider thread a queued run would start on leaves it queued: the thread's model moved
/// to another instance and no message has taken the conversation there yet.
pub fn provider_thread_refusal(provider_thread: &Record, instance: &str) -> Option<&'static str> {
    (!on_instance(provider_thread, instance)).then_some("a provider switch")
}

/// Whether a queued run still starts where it queued: its root node's folder is the thread's
/// workspace, its provider thread is the one it starts on, and its attempt is on `instance`. One
/// that does not takes the thread's along (`moved`).
pub fn reusable(
    scope_cwd: Option<&str>,
    cwd: Option<&str>,
    stored: &Record,
    provider_thread: &Record,
    attempt_instance: Option<&str>,
    instance: &str,
) -> bool {
    scope_cwd.is_some()
        && scope_cwd == cwd
        && text(stored, "providerThreadId") == text(provider_thread, "id")
        && attempt_instance == Some(instance)
}

/// `executionIdentityEvents`: the run's checkpoint scope, `root` node and `attempt` as it starts,
/// in the thread's folder `cwd` and on the provider thread and instance of `start`, for a run
/// whose thread moved to another conversation, provider or folder while it waited.
pub fn moved(
    start: &Start<'_>,
    mut root: Record,
    mut attempt: Record,
    scope_id: &str,
    cwd: &str,
) -> Vec<Domain> {
    let scope = ordered(&[
        ("id", json!(scope_id)),
        ("threadId", json!(start.thread_id)),
        ("runId", json!(start.run_id)),
        ("nodeId", json!(start.root_node_id)),
        ("parentScopeId", Value::Null),
        ("providerThreadId", json!(start.provider_thread_id)),
        ("kind", json!("root_run")),
        ("ordinalWithinParent", json!(0)),
        ("advancesAppRunCount", json!(true)),
        ("cwd", json!(cwd)),
        ("createdAt", json!(start.now)),
    ]);
    root.insert("providerThreadId".into(), json!(start.provider_thread_id));
    root.insert("checkpointScopeId".into(), json!(scope_id));
    attempt.insert("providerInstanceId".into(), json!(start.instance));
    attempt.insert("providerThreadId".into(), json!(start.provider_thread_id));
    [
        ("checkpoint-scope.created", scope),
        ("node.updated", root),
        ("run-attempt.updated", attempt),
    ]
    .into_iter()
    .map(|(kind, payload)| {
        system_event(
            kind,
            start.thread_id,
            Some(start.run_id),
            Some(start.root_node_id),
            start.instance,
            start.now,
            payload,
        )
    })
    .collect()
}

/// What a queued run starts with, shared by the records it writes.
#[derive(Debug, Clone, Copy)]
pub struct Start<'a> {
    pub thread_id: &'a str,
    pub run_id: &'a str,
    pub root_node_id: &'a str,
    pub instance: &'a str,
    pub provider_thread_id: &'a str,
    pub run_ordinal: i64,
    pub fresh: bool,
    pub now: &'a str,
}

/// The provider thread as the run starts on it: not loaded unless it errored, with a session id
/// (made by `session_id` only when it had none) and the run's ordinal as its last, and first when
/// it had none.
pub fn starting_thread(
    start: &Start<'_>,
    provider_thread: &Record,
    session_id: impl FnOnce() -> String,
) -> Record {
    let mut starting = provider_thread.clone();
    if starting.get("providerSessionId").is_none_or(Value::is_null) {
        starting.insert("providerSessionId".into(), json!(session_id()));
    }
    let status = if text(provider_thread, "status") == Some("error") {
        "error"
    } else {
        "not_loaded"
    };
    starting.insert("status".into(), json!(status));
    if starting.get("firstRunOrdinal").is_none_or(Value::is_null) {
        starting.insert("firstRunOrdinal".into(), json!(start.run_ordinal));
    }
    starting.insert("lastRunOrdinal".into(), json!(start.run_ordinal));
    starting.insert("updatedAt".into(), json!(start.now));
    starting
}

/// The run's message as a completed `user_message` item on its root node (`item_id`), with the
/// model change since the last message, the sender, the composer's context and the
/// notification it carries, and a delegated task's completion notice (`delegated`) after it.
pub fn item(
    start: &Start<'_>,
    item_id: &str,
    message: &Record,
    model_switch: Value,
    delegated: Option<&Record>,
) -> Record {
    let message_id = text(message, "id").unwrap_or_default();
    let mut item = ordered(&[
        ("id", json!(item_id)),
        ("threadId", json!(start.thread_id)),
        ("runId", json!(start.run_id)),
        ("nodeId", json!(start.root_node_id)),
        ("providerThreadId", json!(start.provider_thread_id)),
        ("providerTurnId", Value::Null),
        ("nativeItemRef", Value::Null),
        ("parentItemId", Value::Null),
        ("ordinal", json!(start.run_ordinal * 100)),
        ("status", json!("completed")),
        ("title", Value::Null),
        ("startedAt", json!(start.now)),
        ("completedAt", json!(start.now)),
        ("updatedAt", json!(start.now)),
        ("createdBy", message["createdBy"].clone()),
        ("creationSource", message["creationSource"].clone()),
        ("type", json!("user_message")),
        ("messageId", json!(message_id)),
        (
            "scheduledTaskId",
            message
                .get("scheduledTaskId")
                .cloned()
                .unwrap_or(Value::Null),
        ),
        (
            "freshContext",
            if start.fresh {
                json!(true)
            } else {
                Value::Null
            },
        ),
        ("inputIntent", json!("queued_turn")),
        ("text", message["text"].clone()),
        ("attachments", message["attachments"].clone()),
        ("modelSwitch", model_switch),
    ]);
    for key in ["scheduledTaskId", "freshContext", "modelSwitch"] {
        if item.get(key).is_some_and(Value::is_null) {
            item.shift_remove(key);
        }
    }
    item_with_sender(&mut item, message.get("senderThreadId"));
    composer_context::insert(&mut item, message.get("context"));
    if let Some(Value::Object(notification)) = message.get("notification") {
        notification_item(&mut item, notification);
    }
    if let Some(notice) = delegated {
        notification_item(&mut item, notice);
    }
    item
}

/// The sessions a fresh run releases (`sessionsReleasedByFreshContext`): the active provider
/// thread's session (`active_session`), unless the run starts on it, it already ended or it hosts
/// other native threads.
pub fn released_sessions(
    bound: Vec<BoundSession>,
    active_session: Option<&str>,
    new_session: Option<&str>,
) -> Vec<BoundSession> {
    bound
        .into_iter()
        .filter(|session| {
            Some(session.id.as_str()) == active_session
                && Some(session.id.as_str()) != new_session
                && session.status != "stopped"
                && session.status != "error"
                && !session.hosts_many_threads
        })
        .collect()
}

/// Whether a run continues the work before it whatever started it (`wakeWorkStartedAt`): it
/// carries a notification, such as the wake of background work, or continues a restarted run.
pub fn continues(message: &Record, stored: &Record) -> bool {
    message
        .get("notification")
        .is_some_and(|notification| !notification.is_null())
        || stored
            .get("restartContinuationOfRunId")
            .is_some_and(Value::is_string)
}

/// Whether the message is an agent's, which continues the work before it only when the queue
/// drains it on its own.
pub fn agent_message(message: &Record) -> bool {
    text(message, "createdBy") == Some("agent")
        && text(message, "creationSource") == Some("mcp")
        && message.get("senderThreadId").is_some_and(Value::is_string)
}

/// The run whose end drains `queued` on its own (`queueDelivery` is `automatic-queue`), unless
/// nothing ended or `queued` was held. It drains it only when Stop did not reach that run.
pub fn delivery_ended_run(runs: &[Record], queued: &Record, options: &Options) -> Option<String> {
    let ended = if options.latest_run_ended {
        latest_executed(runs).and_then(|run| text(run, "id").map(str::to_owned))
    } else {
        options.ended_run_id.clone()
    }?;
    (!is_held(queued)).then_some(ended)
}

/// The run as it starts: on its model, instance, provider thread and place, out of the queue,
/// counting its work from when the run before it started when it `continues` that work.
pub fn starting_run(
    start: &Start<'_>,
    stored: &Record,
    model_selection: &Value,
    runs: &[Record],
    continues: bool,
) -> Record {
    let mut changes = vec![
        ("modelSelection", model_selection.clone()),
        ("providerInstanceId", json!(start.instance)),
        ("providerThreadId", json!(start.provider_thread_id)),
        ("ordinal", json!(start.run_ordinal)),
        ("status", json!("starting")),
        ("queuePosition", Value::Null),
        ("startedAt", Value::Null),
        ("contextHandoffId", Value::Null),
    ];
    if continues && let Some(started) = previous_work_started_at(runs) {
        changes.push(("workStartedAt", started));
    }
    schemas::with(stored, &changes, RUN)
}

/// Whether the run drops a fork's pending context: a fresh session does, unless a scheduled task
/// sent it.
pub fn drops_fork(fresh: bool, message: &Record) -> bool {
    fresh && !scheduled(message)
}

/// The records of a queued run as it starts.
#[derive(Debug, Clone)]
pub struct Starting {
    /// What it takes along when its thread moved on while it waited (`moved`), else nothing.
    pub moved: Vec<Domain>,
    /// `starting_thread`.
    pub provider_thread: Record,
    /// `item`.
    pub item: Record,
    /// `starting_run`.
    pub run: Record,
}

/// What a queued run's start writes, in order: the thread's change of model, the fork transfer a
/// fresh session supersedes, the sessions it releases, then its own records (`starting`).
pub fn events(
    start: &Start<'_>,
    selection: Option<Domain>,
    transfer: Option<&Record>,
    released: &[BoundSession],
    starting: Starting,
) -> Vec<Domain> {
    let event = |kind, run_id, node_id, payload| {
        system_event(
            kind,
            start.thread_id,
            run_id,
            node_id,
            start.instance,
            start.now,
            payload,
        )
    };
    let mut events: Vec<Domain> = selection.into_iter().collect();
    events.extend(transfer.map(|transfer| {
        event(
            "context-transfer.updated",
            Some(start.run_id),
            None,
            superseded(transfer, start.now),
        )
    }));
    events.extend(released.iter().map(|session| {
        detached_event(
            start.thread_id,
            session,
            start.now,
            FRESH_CONTEXT_DETACH_REASON,
        )
        .domain()
    }));
    events.extend(starting.moved);
    events.extend([
        event(
            "provider-thread.updated",
            None,
            None,
            starting.provider_thread,
        ),
        event(
            "turn-item.updated",
            Some(start.run_id),
            Some(start.root_node_id),
            starting.item,
        ),
        event(
            "run.updated",
            Some(start.run_id),
            Some(start.root_node_id),
            starting.run,
        ),
    ]);
    events
}

/// The server's command that starts a queued run.
pub fn command_id(run_id: &str) -> String {
    format!("command:system:start-queued:{run_id}")
}

/// The effects of a queued run's start: detaching each released session, then the turn's start,
/// whose id ends in the command's event id (`event_id`).
pub fn effects(
    command_id: &str,
    run_id: &str,
    released: &[BoundSession],
    event_id: &str,
) -> Vec<Effect> {
    let mut effects: Vec<Effect> = released
        .iter()
        .map(|session| detach_effect(command_id, session, FRESH_CONTEXT_DETACH_REASON, false))
        .collect();
    effects.push(Effect {
        id: format!("effect:{command_id}:provider-turn.start:{run_id}:{event_id}"),
        request: json!({ "type": "provider-turn.start", "runId": run_id }),
    });
    effects
}
