//! What the queue commands decide, ported from `Orchestrator.ts`: `queued-run.cancel`
//! (`dispatchQueuedRunCancel`, `queuedRunCancellationEvents`), `queued-run.edit`
//! (`dispatchQueuedRunEdit`), `queue.resume` and `queued-run.start`, and the runs archive and
//! delete cancel, from the runs, messages and rows `tern-server-threads`' `control` reads in the
//! command's transaction and hands in. The run helpers the other decisions share
//! (`isActiveRun`, `latestExecutedRun`) are here too.

use serde_json::{Map, Value, json};
use tern_server_projection_model::composer_context;
use tern_server_projection_model::thread::Thread;
use tern_server_wire::schema::js_trim;
use tern_server_wire::time::parse_millis;

use super::decide::thread_event;
use super::plan::{Event, Plan, Refusal, not_applied, not_applied_yet};
use crate::turns::commands::is_slash_command;
use crate::turns::intake::WORKSPACE_PREPARATION_INPUT;
use crate::turns::schemas::{self, RUN};

fn text<'a>(payload: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    payload.get(key).and_then(Value::as_str)
}

/// A scheduled task's prompt, which waits and starts as a user's message does.
pub fn scheduled(message: &Map<String, Value>) -> bool {
    message
        .get("scheduledTaskId")
        .is_some_and(|value| !value.is_null())
        && ["notification", "delegatedCompletion"]
            .iter()
            .all(|key| message.get(*key).is_none_or(Value::is_null))
}

/// `isActiveRun`.
pub fn is_active(run: &Map<String, Value>) -> bool {
    matches!(
        text(run, "status"),
        Some("preparing" | "starting" | "running" | "waiting")
    )
}

/// `latestExecutedRun`: the run that ran last, a queued run or one cancelled before it started
/// left out.
pub fn latest_executed(runs: &[Map<String, Value>]) -> Option<&Map<String, Value>> {
    let end = |run: &Map<String, Value>| {
        text(run, "completedAt")
            .and_then(parse_millis)
            .unwrap_or(i64::MAX)
    };
    let ordinal =
        |run: &Map<String, Value>| run.get("ordinal").and_then(Value::as_i64).unwrap_or(0);
    runs.iter()
        .filter(|run| text(run, "status") != Some("queued"))
        .filter(|run| {
            !(text(run, "status") == Some("cancelled")
                && run.get("startedAt").is_none_or(Value::is_null))
        })
        .max_by_key(|run| (end(run), ordinal(run)))
}

/// Whether a queued message runs on the model the thread is on when it starts, not the one it
/// was queued with (`followsCurrentConversation`): a message that names no model, a monitor's
/// wake or a delegated task's.
pub fn follows_thread_selection(message: &Map<String, Value>) -> bool {
    message.get("followsThreadSelection") == Some(&json!(true))
        || super::watches::is_monitor_wake(message)
        || message.contains_key("delegatedCompletion")
}

/// Whether the queued `run` that sends `message` starts on the thread's model and in its
/// conversation: its message follows the thread, or the thread left the provider instance the run
/// queued for. Own mode starts no run on another instance than the thread's, so a run that kept
/// its own would wait forever and hold up the queue behind it.
pub fn follows_thread(
    message: &Map<String, Value>,
    run: &Map<String, Value>,
    thread_selection: &Value,
) -> bool {
    follows_thread_selection(message)
        || run
            .get("modelSelection")
            .is_none_or(|selection| selection["instanceId"] != thread_selection["instanceId"])
}

/// Whether `latestRootProviderFailure` reads the run's root failure: only a failed run has one.
pub fn has_root_failure(run: &Map<String, Value>) -> bool {
    text(run, "status") == Some("failed")
}

/// Whether a root failure of `class` is a usage limit, which holds the thread's queue.
pub fn usage_limit(class: Option<&str>) -> bool {
    class == Some("usage_limit")
}

/// The run `usageLimitHoldsQueue` asks about: the latest of the instance's own runs that ran.
pub fn instance_latest_executed(
    runs: &[Map<String, Value>],
    instance: Option<&str>,
) -> Option<Map<String, Value>> {
    let own: Vec<Map<String, Value>> = runs
        .iter()
        .filter(|run| text(run, "providerInstanceId") == instance)
        .cloned()
        .collect();
    latest_executed(&own).cloned()
}

/// `usageLimitHoldsQueue` of the instance's `limited` run, its root `failure` and its latest
/// session's last error: the failure is a usage limit, the session reports no other error since
/// (`threadErrorSummary`), and nothing ran after it.
pub fn usage_limit_holds_queue(
    runs: &[Map<String, Value>],
    limited: &Map<String, Value>,
    failure: &Map<String, Value>,
    session_error: Option<&str>,
) -> bool {
    let current = session_error.is_none_or(|error| text(failure, "message") == Some(error));
    current
        && usage_limit(text(failure, "class"))
        && latest_executed(runs).and_then(|run| text(run, "id")) == text(limited, "id")
}

/// An event of the command, scoped as `emit` scopes it.
pub fn scoped(
    kind: &'static str,
    thread_id: &str,
    run_id: Option<&str>,
    node_id: Option<&str>,
    provider_instance_id: Option<&str>,
    now: &str,
    payload: Map<String, Value>,
) -> Event {
    Event {
        kind,
        thread_id: thread_id.to_owned(),
        run_id: run_id.map(str::to_owned),
        node_id: node_id.map(str::to_owned),
        provider_instance_id: provider_instance_id.map(str::to_owned),
        occurred_at: now.to_owned(),
        payload,
        ..Event::default()
    }
}

/// `{ ...payload, status, completedAt }`.
pub fn settled(payload: &Map<String, Value>, status: &str, now: &str) -> Map<String, Value> {
    let mut out = payload.clone();
    out.insert("status".into(), json!(status));
    out.insert("completedAt".into(), json!(now));
    out
}

/// A run's `run.updated` with its queue hold changed: run, provider instance, no node.
pub fn hold_event(thread_id: &str, run: &Map<String, Value>, held: bool, now: &str) -> Event {
    scoped(
        "run.updated",
        thread_id,
        text(run, "id"),
        None,
        text(run, "providerInstanceId"),
        now,
        schemas::with(run, &[("queueHeld", json!(held))], RUN),
    )
}

/// The queued run `run_id` of the thread's `runs`, or why it is not one.
pub fn queued_run(
    runs: Vec<Map<String, Value>>,
    run_id: &str,
) -> Result<Map<String, Value>, Refusal> {
    runs.into_iter()
        .find(|run| text(run, "id") == Some(run_id) && text(run, "status") == Some("queued"))
        .ok_or_else(|| Refusal::Dispatch(format!("Run {run_id} is not queued.")))
}

/// What cancelling a queued run does with the message it carries, before the run's
/// cancellation (`dispatchQueuedRunCancel`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cancel {
    /// Only the run, its attempt and its root node are cancelled.
    Run,
    /// The run is a delegated result's wake, which is disposed of first.
    Wake,
}

/// How a queued run carrying `message` is cancelled, or why it is not: `explicit` is a
/// `queued-run.cancel`, where an interrupt that selects the queued run is not.
pub fn queued_cancel(message: &Map<String, Value>, explicit: bool) -> Result<Cancel, Refusal> {
    if message
        .get("context")
        .is_some_and(|context| context.get("guest").is_some())
    {
        return Err(not_applied(
            "cancelling a guest's message",
            "guest links are not ported",
        ));
    }
    if !message.contains_key("delegatedCompletion") {
        return Ok(Cancel::Run);
    }
    // Interrupt also selects queued runs here. Only explicit cancellation dismisses a wake.
    if !explicit {
        return Err(not_applied(
            "interrupting a delegated result's wake",
            "cancel the queued run instead",
        ));
    }
    Ok(Cancel::Wake)
}

/// Why a delegated result's wake is no longer the one to dispose of.
pub fn stale_wake(run_id: &str) -> Refusal {
    Refusal::Dispatch(format!(
        "Run {run_id} no longer matches the pending delegated results."
    ))
}

/// `queuedRunCancellationEvents`: the run, and its attempt and root node when both are recorded.
pub fn cancellation(
    thread_id: &str,
    run: &Map<String, Value>,
    root: Option<&Map<String, Value>>,
    attempt: Option<&Map<String, Value>>,
    now: &str,
) -> Vec<Event> {
    let run_id = text(run, "id");
    let instance = text(run, "providerInstanceId");
    let mut cancelled = run.clone();
    cancelled.insert("status".into(), json!("cancelled"));
    cancelled.insert("queuePosition".into(), Value::Null);
    cancelled.insert("completedAt".into(), json!(now));
    let mut events = vec![scoped(
        "run.updated",
        thread_id,
        run_id,
        text(run, "rootNodeId"),
        instance,
        now,
        cancelled,
    )];
    if let (Some(attempt), Some(root)) = (attempt, root) {
        events.push(scoped(
            "run-attempt.updated",
            thread_id,
            run_id,
            text(root, "id"),
            instance,
            now,
            settled(attempt, "cancelled", now),
        ));
    }
    if let Some(root) = root {
        events.push(scoped(
            "node.updated",
            thread_id,
            run_id,
            text(root, "id"),
            instance,
            now,
            settled(root, "cancelled", now),
        ));
    }
    events
}

/// The runs of `statuses` a cancellation ends, in the thread's order.
pub fn cancelled_runs<'a>(
    runs: &'a [Map<String, Value>],
    statuses: &[&str],
) -> Vec<&'a Map<String, Value>> {
    runs.iter()
        .filter(|run| text(run, "status").is_some_and(|status| statuses.contains(&status)))
        .collect()
}

/// Whether a cancellation reads the command executions of a preparation it cancels: only with
/// `preparation`, and when a cancelled run is preparing.
pub fn cancels_preparation(cancelled: &[&Map<String, Value>], preparation: bool) -> bool {
    preparation
        && cancelled
            .iter()
            .any(|run| text(run, "status") == Some("preparing"))
}

/// What the cancelled runs' rows read: their command executions when a preparation is
/// cancelled, and their attempts and nodes under way, each in the order the store lists them.
#[derive(Debug, Default)]
pub struct Underway {
    pub commands: Vec<Map<String, Value>>,
    pub attempts: Vec<Map<String, Value>>,
    pub nodes: Vec<Map<String, Value>>,
}

/// The `cancelled` runs ended, with the workspace preparation of a preparing one when
/// `preparation`, and their attempts and nodes under way.
pub fn cancel_runs(
    thread_id: &str,
    cancelled: &[&Map<String, Value>],
    preparation: bool,
    underway: Underway,
    now: &str,
) -> Vec<Event> {
    let instance_of = |run_id: Option<&str>| {
        cancelled
            .iter()
            .find(|run| text(run, "id") == run_id)
            .and_then(|run| text(run, "providerInstanceId"))
    };
    let mut events = Vec::new();
    for run in cancelled {
        let mut payload = (*run).clone();
        payload.insert("status".into(), json!("cancelled"));
        payload.insert("queuePosition".into(), Value::Null);
        payload.insert("completedAt".into(), json!(now));
        events.push(scoped(
            "run.updated",
            thread_id,
            text(run, "id"),
            None,
            text(run, "providerInstanceId"),
            now,
            payload,
        ));
    }
    for run in cancelled
        .iter()
        .filter(|run| preparation && text(run, "status") == Some("preparing"))
    {
        let run_id = text(run, "id");
        let item = underway.commands.iter().find(|item| {
            text(item, "runId") == run_id
                && text(item, "input") == Some(WORKSPACE_PREPARATION_INPUT)
                && text(item, "status") == Some("running")
        });
        if let Some(item) = item {
            let mut item = item.clone();
            let node_id = text(&item, "nodeId").map(str::to_owned);
            item.insert("status".into(), json!("cancelled"));
            item.insert("title".into(), json!("Workspace preparation cancelled"));
            item.insert("completedAt".into(), json!(now));
            item.insert("updatedAt".into(), json!(now));
            events.push(scoped(
                "turn-item.updated",
                thread_id,
                run_id,
                node_id.as_deref(),
                text(run, "providerInstanceId"),
                now,
                item,
            ));
        }
    }
    for attempt in &underway.attempts {
        let run_id = text(attempt, "runId").map(str::to_owned);
        events.push(scoped(
            "run-attempt.updated",
            thread_id,
            run_id.as_deref(),
            text(attempt, "rootNodeId"),
            instance_of(run_id.as_deref()),
            now,
            settled(attempt, "cancelled", now),
        ));
    }
    for node in &underway.nodes {
        let run_id = text(node, "runId").map(str::to_owned);
        events.push(scoped(
            "node.updated",
            thread_id,
            run_id.as_deref(),
            text(node, "id"),
            instance_of(run_id.as_deref()),
            now,
            settled(node, "cancelled", now),
        ));
    }
    events
}

/// The runtime requests nobody answered, cancelled with the thread they ask in.
pub fn deleted_requests(
    thread_id: &str,
    requests: Vec<Map<String, Value>>,
    now: &str,
) -> Vec<Event> {
    requests
        .into_iter()
        .map(|mut payload| {
            let node_id = text(&payload, "nodeId").map(str::to_owned);
            payload.insert("status".into(), json!("cancelled"));
            payload.insert(
                "responseCapability".into(),
                json!({ "type": "not_resumable", "reason": "The thread was deleted." }),
            );
            payload.insert("resolvedAt".into(), json!(now));
            scoped(
                "runtime-request.updated",
                thread_id,
                None,
                node_id.as_deref(),
                None,
                now,
                payload,
            )
        })
        .collect()
}

/// `dispatchQueuedRunEdit`'s first check, before the thread is read.
pub fn edit_text(run_id: &str, new_text: &str) -> Result<(), Refusal> {
    if js_trim(new_text).is_empty() {
        return Err(Refusal::Dispatch(format!(
            "Queued run {run_id} cannot be edited to an empty message."
        )));
    }
    Ok(())
}

/// What `queued-run.edit` changes.
#[derive(Debug, Clone, Copy)]
pub struct Edit<'a> {
    pub thread_id: &'a str,
    pub run_id: &'a str,
    pub new_text: &'a str,
    /// The composer context sent with the text, which replaces the message's.
    pub context: Option<&'a Value>,
    pub now: &'a str,
}

/// `dispatchQueuedRunEdit` of the queued `run`, its `message` and the turn item that shows the
/// message, when one is recorded.
pub fn queued_edit(
    edit: Edit<'_>,
    run: &Map<String, Value>,
    message: Option<&Map<String, Value>>,
    item: Option<Map<String, Value>>,
) -> Result<Plan, Refusal> {
    let Edit {
        thread_id,
        run_id,
        new_text,
        context,
        now,
    } = edit;
    let Some(message) = message else {
        return Err(Refusal::Dispatch(format!(
            "Queued run {run_id} has no user message."
        )));
    };
    if message.contains_key("delegatedCompletion") || message.contains_key("notification") {
        return Err(Refusal::Dispatch(
            "Automatic completion deliveries cannot be edited.".to_owned(),
        ));
    }
    if message
        .get("context")
        .is_some_and(|context| context.get("guest").is_some())
    {
        return Err(Refusal::Dispatch(
            "A guest's message cannot be edited. Cancel it instead.".to_owned(),
        ));
    }
    if run.contains_key("outputSchema") {
        return Err(not_applied(
            "editing a run that owes a result",
            "requested results come with the orchestration tools, not ported",
        ));
    }
    let instance = text(run, "providerInstanceId");
    let root_id = text(run, "rootNodeId");
    let mut events = Vec::new();
    // A parked steer edited into a command waits for its own turn instead.
    let attachments = message
        .get("attachments")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    if run.contains_key("steerWhenReadyRunId") && is_slash_command(new_text, attachments) {
        let mut unparked = run.clone();
        unparked.shift_remove("steerWhenReadyRunId");
        events.push(scoped(
            "run.updated",
            thread_id,
            Some(run_id),
            root_id,
            instance,
            now,
            unparked,
        ));
    }
    let mut edited = message.clone();
    edited.insert("text".into(), json!(new_text));
    composer_context::insert(&mut edited, context);
    edited.insert("updatedAt".into(), json!(now));
    events.push(scoped(
        "message.updated",
        thread_id,
        Some(run_id),
        root_id,
        instance,
        now,
        edited,
    ));
    if let Some(mut item) = item {
        item.insert("text".into(), json!(new_text));
        composer_context::insert(&mut item, context);
        item.insert("updatedAt".into(), json!(now));
        events.push(scoped(
            "turn-item.updated",
            thread_id,
            Some(run_id),
            root_id,
            instance,
            now,
            item,
        ));
    }
    Ok(Plan {
        events,
        ..Plan::default()
    })
}

/// What `queue.resume` and `queued-run.start` read of the thread besides itself.
#[derive(Debug)]
pub struct Resume<'a> {
    pub thread_id: &'a str,
    /// The thread's runs by ordinal.
    pub runs: &'a [Map<String, Value>],
    /// Set for `queued-run.start`: the message of the run it selects, when that run is queued
    /// and has one.
    pub selected: Option<Option<&'a Map<String, Value>>>,
    /// Whether the latest run stopped on a usage limit, which holds the queue.
    pub usage_limited: bool,
    pub now: &'a str,
}

/// `queue.resume` and `queued-run.start`: every queued run released. The run starts after the
/// command commits (`turns::queue`).
pub fn queue_resume(thread: &Thread, resume: &Resume<'_>) -> Result<Plan, Refusal> {
    let Resume {
        thread_id,
        runs,
        selected,
        usage_limited,
        now,
    } = *resume;
    if thread.archived() || thread.deleted() {
        return Err(Refusal::Dispatch(format!(
            "Thread {thread_id} is not active."
        )));
    }
    if let Some(message) = selected {
        let startable = message.is_some_and(|message| {
            !message.contains_key("delegatedCompletion") && !message.contains_key("notification")
        });
        if !startable || runs.iter().any(is_active) {
            return Err(Refusal::Dispatch(
                "A queued user message can only be sent now while the thread is stopped."
                    .to_owned(),
            ));
        }
    }
    if usage_limited {
        return Err(not_applied_yet("resuming a queue a usage limit holds"));
    }
    let queued: Vec<&Map<String, Value>> = runs
        .iter()
        .filter(|run| text(run, "status") == Some("queued"))
        .collect();
    if queued.is_empty() {
        let mut event = thread_event("thread.metadata-updated", thread, now)?;
        event.provider_instance_id = None;
        return Ok(Plan {
            events: vec![event],
            ..Plan::default()
        });
    }
    Ok(Plan {
        events: queued
            .into_iter()
            .map(|run| hold_event(thread_id, run, false, now))
            .collect(),
        ..Plan::default()
    })
}

/// The queued run `queued-run.start` selects, when it is queued.
pub fn selected_run<'a>(
    runs: &'a [Map<String, Value>],
    selected: &str,
) -> Option<&'a Map<String, Value>> {
    runs.iter()
        .find(|run| text(run, "id") == Some(selected) && text(run, "status") == Some("queued"))
}
