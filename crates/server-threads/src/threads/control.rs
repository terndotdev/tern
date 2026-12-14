//! The commands that act on a thread's work in flight, ported from `Orchestrator.ts`:
//! `runtime-request.respond` (`dispatchRuntimeRequestRespond`), `thread.stop`
//! (`dispatchThreadStop`, `dispatchRunInterrupt`, `markStoppedRun`, `holdStoppedThread`),
//! `queued-run.cancel`, `queued-run.edit`, `queue.resume` and `queued-run.start`, and the two
//! commands effects send: `thread.background-work.settle` and `runtime-request.delivery.fail`.
//!
//! Each decision reads the projection in the command's transaction, as `decide` does. Stop ends a
//! provider's native subagents with the run (`endNativeSubagentTrees`) and ends the thread's
//! pull request watches while holding its queue.

use std::collections::HashSet;

use rusqlite::{OptionalExtension, Transaction};
use serde_json::{Map, Value, json};

use super::command::{Command, Kind};
use super::decide::{
    Effect, Event, Plan, Refusal, end_watches, limit_recovery_with, load, not_applied,
    not_applied_yet, thread_event,
};
use super::thread::{Thread, iso};
use crate::turns::ids;
use crate::turns::schemas::{self, RUN, ordered};
use tern_server_wire::schema::js_trim;

type Decided = Result<Plan, Refusal>;

/// `RUN_STOPPED_BY_USER_REASON`.
const STOPPED_BY_USER: &str = "Stopped by user";
/// `RUNTIME_REQUEST_DELIVERY_FAILED_MESSAGE`, which names upstream's app; tern's names tern.
const DELIVERY_FAILED: &str = "tern could not confirm that your answer reached the agent. If the run stays stuck, stop it and try again.";

fn text<'a>(payload: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    payload.get(key).and_then(Value::as_str)
}

fn decode(stored: String) -> Option<Map<String, Value>> {
    serde_json::from_str(&stored).ok()
}

/// The stored payloads a query returns, in its order.
fn payloads(
    transaction: &Transaction<'_>,
    sql: &str,
    params: impl rusqlite::Params,
) -> rusqlite::Result<Vec<Map<String, Value>>> {
    Ok(transaction
        .prepare_cached(sql)?
        .query_map(params, |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .filter_map(decode)
        .collect())
}

fn payload(
    transaction: &Transaction<'_>,
    sql: &str,
    params: impl rusqlite::Params,
) -> rusqlite::Result<Option<Map<String, Value>>> {
    Ok(transaction
        .prepare_cached(sql)?
        .query_row(params, |row| row.get::<_, String>(0))
        .optional()?
        .and_then(decode))
}

/// The thread's runs by ordinal.
pub fn runs(
    transaction: &Transaction<'_>,
    thread_id: &str,
) -> rusqlite::Result<Vec<Map<String, Value>>> {
    payloads(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_runs WHERE thread_id = ?1 \
         ORDER BY ordinal ASC",
        [thread_id],
    )
}

fn node(transaction: &Transaction<'_>, id: &str) -> rusqlite::Result<Option<Map<String, Value>>> {
    payload(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_nodes WHERE node_id = ?1",
        [id],
    )
}

fn attempt(
    transaction: &Transaction<'_>,
    id: &str,
) -> rusqlite::Result<Option<Map<String, Value>>> {
    payload(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_run_attempts WHERE attempt_id = ?1",
        [id],
    )
}

pub(crate) fn provider_thread(
    transaction: &Transaction<'_>,
    id: &str,
) -> rusqlite::Result<Option<Map<String, Value>>> {
    Ok(payload(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_provider_threads \
         WHERE provider_thread_id = ?1",
        [id],
    )?
    .map(|stored| schemas::provider_thread(&stored).unwrap_or(stored)))
}

pub(crate) fn message(
    transaction: &Transaction<'_>,
    thread_id: &str,
    id: &str,
) -> rusqlite::Result<Option<Map<String, Value>>> {
    payload(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_messages \
         WHERE thread_id = ?1 AND message_id = ?2",
        [thread_id, id],
    )
}

/// A message the server or a provider sent on its own: a wake, a delegated result, a scheduled
/// task's prompt.
pub(crate) fn automatic(message: &Map<String, Value>) -> bool {
    ["notification", "delegatedCompletion", "scheduledTaskId"]
        .iter()
        .any(|key| message.get(*key).is_some_and(|value| !value.is_null()))
        || text(message, "createdBy") != Some("user")
}

/// A scheduled task's prompt, which waits and starts as a user's message does.
pub(crate) fn scheduled(message: &Map<String, Value>) -> bool {
    message
        .get("scheduledTaskId")
        .is_some_and(|value| !value.is_null())
        && ["notification", "delegatedCompletion"]
            .iter()
            .all(|key| message.get(*key).is_none_or(Value::is_null))
}

/// A message that waits and starts as a typed one does: the user's, a scheduled task's prompt,
/// an agent's (which only gains its sender note), or a delegated task's wake. Notifications are
/// not ported.
pub(crate) fn starts_as_typed(message: &Map<String, Value>) -> bool {
    !automatic(message)
        || scheduled(message)
        || (text(message, "createdBy") == Some("agent")
            && message.get("notification").is_none_or(Value::is_null))
}

/// `isActiveRun`.
pub(crate) fn is_active(run: &Map<String, Value>) -> bool {
    matches!(
        text(run, "status"),
        Some("preparing" | "starting" | "running" | "waiting")
    )
}

/// `latestExecutedRun`: the run that ran last, a queued run or one cancelled before it started
/// left out.
pub(crate) fn latest_executed(runs: &[Map<String, Value>]) -> Option<&Map<String, Value>> {
    let end = |run: &Map<String, Value>| {
        text(run, "completedAt")
            .and_then(super::thread::parse_millis)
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

/// `latestRootProviderFailure`: the failed run's last error on its root node.
pub(crate) fn root_failure(
    transaction: &Transaction<'_>,
    run: &Map<String, Value>,
) -> rusqlite::Result<Option<Map<String, Value>>> {
    if text(run, "status") != Some("failed") {
        return Ok(None);
    }
    let failure: Option<String> = transaction
        .prepare_cached(
            "SELECT payload_json -> '$.failure' \
             FROM orchestration_v2_projection_turn_items \
             WHERE run_id = ?1 AND node_id = ?2 AND type = 'error' AND status = 'failed' \
             ORDER BY updated_at DESC, ordinal DESC, turn_item_id DESC LIMIT 1",
        )?
        .query_row(
            [
                text(run, "id").unwrap_or_default(),
                text(run, "rootNodeId").unwrap_or_default(),
            ],
            |row| row.get(0),
        )
        .optional()
        .map(Option::flatten)?;
    Ok(failure.and_then(|failure| serde_json::from_str(&failure).ok()))
}

/// `latestRootProviderFailure`'s class.
pub(crate) fn root_failure_class(
    transaction: &Transaction<'_>,
    run: &Map<String, Value>,
) -> rusqlite::Result<Option<String>> {
    Ok(root_failure(transaction, run)?
        .and_then(|failure| text(&failure, "class").map(str::to_owned)))
}

/// Whether the thread's latest run stopped on a usage limit, which holds its queue
/// (`usageLimitHoldsQueue`, without the session's last error).
pub(crate) fn usage_limited(
    transaction: &Transaction<'_>,
    runs: &[Map<String, Value>],
) -> rusqlite::Result<bool> {
    match latest_executed(runs) {
        Some(run) => Ok(root_failure_class(transaction, run)?.as_deref() == Some("usage_limit")),
        None => Ok(false),
    }
}

/// `usageLimitHoldsQueue` with no time, as snooze asks it: the instance's latest run stopped on
/// its usage limit, its latest session reports no other error since, and nothing ran after it.
pub(crate) fn usage_limit_holds_queue(
    transaction: &Transaction<'_>,
    thread_id: &str,
    runs: &[Map<String, Value>],
    instance: Option<&str>,
) -> rusqlite::Result<bool> {
    let own: Vec<Map<String, Value>> = runs
        .iter()
        .filter(|run| text(run, "providerInstanceId") == instance)
        .cloned()
        .collect();
    let Some(limited) = latest_executed(&own) else {
        return Ok(false);
    };
    let Some(failure) = root_failure(transaction, limited)? else {
        return Ok(false);
    };
    let session_error: Option<String> = transaction
        .prepare_cached(
            "SELECT json_extract(session.payload_json, '$.lastError') \
             FROM orchestration_v2_projection_provider_sessions AS session \
             JOIN orchestration_v2_projection_provider_session_bindings AS binding \
               ON binding.provider_session_id = session.provider_session_id \
             WHERE binding.thread_id = ?1 \
               AND json_extract(session.payload_json, '$.providerInstanceId') IS ?2 \
             ORDER BY session.updated_at DESC, session.provider_session_id ASC LIMIT 1",
        )?
        .query_row(rusqlite::params![thread_id, instance], |row| row.get(0))
        .optional()
        .map(Option::flatten)?;
    // `threadErrorSummary`: a session error other than the failure's own is the current one.
    let current = session_error
        .as_deref()
        .is_none_or(|error| text(&failure, "message") == Some(error));
    Ok(current
        && text(&failure, "class") == Some("usage_limit")
        && latest_executed(runs).and_then(|run| text(run, "id")) == text(limited, "id"))
}

/// An event of the command, scoped as `emit` scopes it.
fn scoped(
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
fn settled(payload: &Map<String, Value>, status: &str, now: &str) -> Map<String, Value> {
    let mut out = payload.clone();
    out.insert("status".into(), json!(status));
    out.insert("completedAt".into(), json!(now));
    out
}

/// A run's `run.updated` with its queue hold changed: run, provider instance, no node.
pub(crate) fn hold_event(
    thread_id: &str,
    run: &Map<String, Value>,
    held: bool,
    now: &str,
) -> Event {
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

/// `dispatchRuntimeRequestRespond` for a live approval or question.
pub fn respond(
    transaction: &Transaction<'_>,
    command: &Command,
    request_id: &str,
    decision: Option<&str>,
    answers: Option<&Value>,
    now: i64,
) -> rusqlite::Result<Decided> {
    let thread = match load(transaction, &command.thread_id)? {
        Ok(thread) => thread,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let thread_id = &command.thread_id;
    let dispatch = |cause: String| Ok(Err(Refusal::Dispatch(cause)));
    let Some(request) = payload(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_runtime_requests \
         WHERE thread_id = ?1 AND runtime_request_id = ?2",
        [thread_id.as_str(), request_id],
    )?
    else {
        return dispatch(format!("Runtime request {request_id} was not found."));
    };
    let status = text(&request, "status").unwrap_or_default();
    if status != "pending" {
        return dispatch(format!("Runtime request {request_id} is {status}."));
    }
    let capability = request
        .get("responseCapability")
        .cloned()
        .unwrap_or(Value::Null);
    match capability["type"].as_str() {
        Some("not_resumable") => {
            return dispatch(capability["reason"].as_str().unwrap_or_default().to_owned());
        }
        Some("live") => {}
        _ => {
            return Ok(Err(not_applied_yet(
                "an answer the provider takes as a message",
            )));
        }
    }
    let session_id = capability["providerSessionId"].as_str().unwrap_or_default();
    let node_id = text(&request, "nodeId").unwrap_or_default().to_owned();
    let session = payload(
        transaction,
        "SELECT session.payload_json FROM orchestration_v2_projection_provider_sessions AS session \
         JOIN orchestration_v2_projection_provider_session_bindings AS binding \
           ON binding.provider_session_id = session.provider_session_id \
         WHERE binding.thread_id = ?1 AND session.provider_session_id = ?2",
        [thread_id.as_str(), session_id],
    )?;
    let Some(session) = session else {
        return dispatch(format!("Provider session {session_id} was not found."));
    };
    // `decodeUserInputAnswers`: text, a list of choices, or `{ answers }`, which is unwrapped.
    let mut answers = answers.cloned();
    if text(&request, "kind") == Some("user_input")
        && let Some(Value::Object(given)) = &answers
    {
        let mut decoded = Map::new();
        for (question, answer) in given {
            let answer = match answer {
                Value::String(_) => answer.clone(),
                Value::Array(items) if items.iter().all(Value::is_string) => answer.clone(),
                Value::Object(wrapped)
                    if wrapped
                        .get("answers")
                        .and_then(Value::as_array)
                        .is_some_and(|items| items.iter().all(Value::is_string)) =>
                {
                    wrapped["answers"].clone()
                }
                _ => {
                    return Ok(Err(not_applied(
                        "an answer that is not text or a list of choices",
                        "upstream refuses it with its schema's message",
                    )));
                }
            };
            decoded.insert(question.clone(), answer);
        }
        answers = Some(Value::Object(decoded));
    }
    let request_node = node(transaction, &node_id)?
        .filter(|node| text(node, "threadId") == Some(thread_id.as_str()));
    let item = payload(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_turn_items \
         WHERE thread_id = ?1 AND node_id = ?2 \
           AND type IN ('approval_request', 'user_input_request') \
           AND json_extract(payload_json, '$.requestId') = ?3 \
         ORDER BY ordinal ASC LIMIT 1",
        [thread_id.as_str(), node_id.as_str(), request_id],
    )?;
    let resolved_status = if matches!(decision, Some("decline" | "cancel")) {
        "cancelled"
    } else {
        "completed"
    };
    let now_iso = iso(now);
    let driver = text(&session, "driver").map(str::to_owned);
    let instance = text(&session, "providerInstanceId").map(str::to_owned);
    let with_session = |mut event: Event| {
        event.driver = driver.clone();
        event.provider_instance_id = instance.clone();
        event
    };
    let mut resolved = request.clone();
    resolved.insert("status".into(), json!("resolved"));
    resolved.insert("resolvedAt".into(), json!(now_iso));
    if let Some(decision) = decision {
        resolved.insert("decision".into(), json!(decision));
    }
    if let Some(answers) = &answers {
        resolved.insert("answers".into(), answers.clone());
    }
    let run_id = request_node
        .as_ref()
        .and_then(|node| text(node, "runId"))
        .map(str::to_owned);
    let mut events = vec![with_session(scoped(
        "runtime-request.updated",
        thread_id,
        run_id.as_deref(),
        Some(&node_id),
        None,
        &now_iso,
        resolved,
    ))];
    if let Some(request_node) = &request_node {
        events.push(with_session(scoped(
            "node.updated",
            thread_id,
            text(request_node, "runId"),
            text(request_node, "id"),
            None,
            &now_iso,
            settled(request_node, resolved_status, &now_iso),
        )));
    }
    if let Some(item) = &item {
        let mut updated = item.clone();
        if text(item, "type") == Some("user_input_request")
            && let Some(answers) = &answers
        {
            let questions: Map<String, Value> = item
                .get("questions")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|question| {
                    Some((
                        question["id"].as_str()?.to_owned(),
                        question["question"].clone(),
                    ))
                })
                .collect();
            updated.insert(
                "questionAnswer".into(),
                json!({
                    "requestId": request_id,
                    "questionTextById": questions,
                    "answers": answers,
                    "attachmentsByQuestionId": {},
                }),
            );
        }
        updated.insert("status".into(), json!(resolved_status));
        updated.insert("completedAt".into(), json!(now_iso));
        updated.insert("updatedAt".into(), json!(now_iso));
        events.push(with_session(scoped(
            "turn-item.updated",
            thread_id,
            text(item, "runId"),
            text(item, "nodeId"),
            None,
            &now_iso,
            updated,
        )));
    }
    if text(&request, "kind") == Some("user_input")
        && resolved_status == "completed"
        && thread.has("snoozedUntil")
    {
        let mut awake = thread.clone();
        awake.set("snoozedUntil", Value::Null);
        awake.set("snoozedAt", Value::Null);
        awake.set("updatedAt", json!(now_iso));
        match thread_event("thread.unsnoozed", &awake, &now_iso) {
            Ok(event) => events.push(event),
            Err(refusal) => return Ok(Err(refusal)),
        }
    }
    let mut effect_request = json!({
        "type": "runtime-request.respond",
        "providerSessionId": session_id,
        "requestId": request_id,
    });
    if let Some(decision) = decision {
        effect_request["decision"] = json!(decision);
    }
    if let Some(answers) = answers {
        effect_request["answers"] = answers;
    }
    Ok(Ok(Plan {
        events,
        effects: vec![Effect {
            id: format!(
                "effect:{}:runtime-request.respond:{request_id}",
                command.command_id
            ),
            request: effect_request,
        }],
        ..Plan::default()
    }))
}

/// `runtime-request.delivery.fail`: an error item on the request's node, as the answer may not
/// have reached the agent.
pub fn delivery_fail(
    transaction: &Transaction<'_>,
    command: &Command,
    request_id: &str,
    now: i64,
) -> rusqlite::Result<Decided> {
    let thread = match load(transaction, &command.thread_id)? {
        Ok(thread) => thread,
        Err(refusal) => return Ok(Err(refusal)),
    };
    if thread.deleted() {
        return Ok(Ok(Plan::default()));
    }
    let node_id: Option<String> = transaction
        .prepare_cached(
            "SELECT node_id FROM orchestration_v2_projection_runtime_requests \
             WHERE thread_id = ?1 AND runtime_request_id = ?2",
        )?
        .query_row([command.thread_id.as_str(), request_id], |row| row.get(0))
        .optional()?;
    let Some(node) = (match node_id {
        Some(id) => node(transaction, &id)?,
        None => None,
    }) else {
        return Ok(Ok(Plan::default()));
    };
    let now_iso = iso(now);
    let item = ordered(&[
        (
            "id",
            json!(format!(
                "turn-item:runtime-request-delivery-failure:{request_id}"
            )),
        ),
        ("threadId", json!(command.thread_id)),
        ("runId", node.get("runId").cloned().unwrap_or(Value::Null)),
        ("nodeId", node["id"].clone()),
        (
            "providerThreadId",
            node.get("providerThreadId").cloned().unwrap_or(Value::Null),
        ),
        (
            "providerTurnId",
            node.get("providerTurnId").cloned().unwrap_or(Value::Null),
        ),
        ("nativeItemRef", Value::Null),
        ("parentItemId", Value::Null),
        ("ordinal", json!(0)),
        ("status", json!("failed")),
        ("title", json!("Answer delivery not confirmed")),
        ("startedAt", json!(now_iso)),
        ("completedAt", json!(now_iso)),
        ("updatedAt", json!(now_iso)),
        ("type", json!("error")),
        (
            "failure",
            json!({ "class": "transport_error", "message": DELIVERY_FAILED, "code": null, "retryable": null }),
        ),
    ]);
    Ok(Ok(Plan {
        events: vec![scoped(
            "turn-item.updated",
            &command.thread_id,
            text(&node, "runId"),
            text(&node, "id"),
            thread.provider_instance_id(),
            &now_iso,
            item,
        )],
        ..Plan::default()
    }))
}

/// The interrupt request item Stop leaves on a run (`run_interrupt_request`).
fn interrupt_request(
    thread_id: &str,
    run: &Map<String, Value>,
    provider_thread_id: &Value,
    provider_turn_id: &Value,
    reason: &str,
    now: &str,
) -> Map<String, Value> {
    let run_id = text(run, "id").unwrap_or_default();
    ordered(&[
        (
            "id",
            json!(ids::run_signal_item(run_id, "interrupt-request")),
        ),
        ("threadId", json!(thread_id)),
        ("runId", json!(run_id)),
        ("nodeId", run["rootNodeId"].clone()),
        ("providerThreadId", provider_thread_id.clone()),
        ("providerTurnId", provider_turn_id.clone()),
        ("nativeItemRef", Value::Null),
        ("parentItemId", Value::Null),
        // `normalizeEvents` gives it its place in the run's range.
        ("ordinal", json!(0)),
        ("status", json!("completed")),
        ("title", json!("Interrupt requested")),
        ("startedAt", json!(now)),
        ("completedAt", json!(now)),
        ("updatedAt", json!(now)),
        ("type", json!("run_interrupt_request")),
        ("message", json!(reason)),
    ])
}

/// `hasRunInterruptRequest`.
fn stop_reached(
    transaction: &Transaction<'_>,
    thread_id: &str,
    run_id: &str,
) -> rusqlite::Result<bool> {
    transaction
        .prepare_cached(
            "SELECT EXISTS (SELECT 1 FROM orchestration_v2_projection_turn_items \
             WHERE thread_id = ?1 AND run_id = ?2 AND type = 'run_interrupt_request')",
        )?
        .query_row([thread_id, run_id], |row| row.get(0))
}

/// `holdStoppedThread`'s limit recovery: the usage limit the latest run stopped on, or the
/// thread's armed recovery, kept with its automatic resume off under the Stop's request.
fn disarmed_recovery(
    transaction: &Transaction<'_>,
    thread: &mut Thread,
    runs: &[Map<String, Value>],
    command_id: &str,
    now: &str,
) -> rusqlite::Result<Result<Option<Event>, Refusal>> {
    let stored = thread.get("limitRecovery").filter(|value| !value.is_null());
    let mut recovery = stored.cloned();
    if let Some(latest) = latest_executed(runs)
        && let Some(failure) = root_failure(transaction, latest)?
        && text(&failure, "class") == Some("usage_limit")
        && text(&failure, "resetAt").is_some_and(|at| super::thread::parse_millis(at).is_some())
        && recovery.as_ref().is_none_or(|recovery| {
            recovery.get("runId") != latest.get("id")
                || recovery.get("resetAt") != failure.get("resetAt")
        })
    {
        recovery = Some(json!({
            "runId": latest.get("id"),
            "resetAt": failure.get("resetAt"),
            "autoResume": false,
            "snooze": false,
        }));
    }
    let Some(recovery) = recovery else {
        return Ok(Ok(None));
    };
    if stored == Some(&recovery) && recovery.get("autoResume") != Some(&json!(true)) {
        return Ok(Ok(None));
    }
    let recovery = match limit_recovery_with(
        &recovery,
        &[
            ("autoResume", json!(false)),
            ("requestId", json!(command_id)),
        ],
    ) {
        Ok(recovery) => recovery,
        Err(refusal) => return Ok(Err(refusal)),
    };
    thread.set("limitRecovery", recovery);
    thread.set("updatedAt", json!(now));
    Ok(
        thread_event("thread.metadata-updated", thread, now).map(|mut event| {
            event.provider_instance_id = None;
            Some(event)
        }),
    )
}

/// `holdStoppedThread` for what own mode holds: the usage limit recovery disarmed, the Stop
/// recorded on each run whose restart continuation has not run yet, so it never starts, and
/// each queued run not held yet held, and the thread's pull request watches ended.
fn hold_stopped(
    transaction: &Transaction<'_>,
    thread: &Thread,
    command_id: &str,
    runs: &[Map<String, Value>],
    reason: &str,
    now: &str,
    events: &mut Vec<Event>,
) -> rusqlite::Result<Result<(), Refusal>> {
    let thread_id = thread.id();
    let mut updated = thread.clone();
    match disarmed_recovery(transaction, &mut updated, runs, command_id, now)? {
        Ok(event) => events.extend(event),
        Err(refusal) => return Ok(Err(refusal)),
    }
    for run in runs {
        let continued = match text(run, "status") {
            Some("cancelled") => true,
            Some("failed") => run.contains_key("restartContinuationOfRunId"),
            _ => false,
        };
        if continued && awaits_restart_continuation(transaction, run)? {
            mark_stopped(transaction, thread_id, run, reason, now, events)?;
        }
        if text(run, "status") == Some("queued") && run.get("queueHeld") != Some(&json!(true)) {
            events.push(hold_event(thread_id, run, true, now));
        }
    }
    if updated
        .get("pullRequests")
        .and_then(Value::as_array)
        .is_some_and(|links| links.iter().any(|link| link.get("watch").is_some()))
    {
        match end_watches(&mut updated)
            .and_then(|()| thread_event("thread.pull-request-synced", &updated, now))
        {
            Ok(event) => events.push(event),
            Err(refusal) => return Ok(Err(refusal)),
        }
    }
    // The delegated results still owed go nowhere: the Stop ends the work that waited on them.
    let runs = super::delegation::completion::runs_after(transaction, thread_id, events)?;
    super::delegation::completion::dispose_cohorts(
        transaction,
        thread_id,
        &runs,
        super::delegation::completion::Disposal::Stop,
        now,
        events,
    )?;
    Ok(Ok(()))
}

/// `awaitsRestartContinuation`: the run's restart continuation is queued or running.
fn awaits_restart_continuation(
    transaction: &Transaction<'_>,
    run: &Map<String, Value>,
) -> rusqlite::Result<bool> {
    let status: Option<String> = transaction
        .prepare_cached("SELECT status FROM orchestration_v2_effect_outbox WHERE effect_id = ?1")?
        .query_row(
            [format!(
                "effect:restart-continuation:{}",
                text(run, "id").unwrap_or_default()
            )],
            |row| row.get(0),
        )
        .optional()?;
    Ok(matches!(status.as_deref(), Some("pending" | "running")))
}

/// `markStoppedRun`: records that Stop reached a run, once, so nothing it left starts again.
fn mark_stopped(
    transaction: &Transaction<'_>,
    thread_id: &str,
    run: &Map<String, Value>,
    reason: &str,
    now: &str,
    events: &mut Vec<Event>,
) -> rusqlite::Result<()> {
    let run_id = text(run, "id").unwrap_or_default();
    if run.get("rootNodeId").is_none_or(Value::is_null)
        || run.get("providerThreadId").is_none_or(Value::is_null)
    {
        return Ok(());
    }
    let pending = events.iter().any(|event| {
        event.kind == "turn-item.updated"
            && text(&event.payload, "runId") == Some(run_id)
            && text(&event.payload, "type") == Some("run_interrupt_request")
    });
    if pending || stop_reached(transaction, thread_id, run_id)? {
        return Ok(());
    }
    events.push(scoped(
        "turn-item.updated",
        thread_id,
        Some(run_id),
        text(run, "rootNodeId"),
        text(run, "providerInstanceId"),
        now,
        interrupt_request(
            thread_id,
            run,
            &run["providerThreadId"],
            &Value::Null,
            reason,
            now,
        ),
    ));
    Ok(())
}

/// `dispatchThreadStop`: interrupts the run under way, or records that Stop reached the last
/// run, and holds the queue. A thread that delegated tasks stops them after it
/// (`delegated-tasks.stop`, queued after the interrupt) unless `stop_delegated` is off, as it is
/// for the Stop that ends a task's own child.
pub fn stop(
    transaction: &Transaction<'_>,
    command: &Command,
    reason: Option<&str>,
    stop_delegated: bool,
    live_sessions: &HashSet<String>,
    now: i64,
) -> rusqlite::Result<Decided> {
    let deleted = matches!(load(transaction, &command.thread_id)?, Ok(thread) if thread.deleted());
    let decided = stop_thread(transaction, command, reason, live_sessions, now)?;
    let Ok(mut plan) = decided else {
        return Ok(decided);
    };
    let delegated: bool = transaction
        .prepare_cached(
            "SELECT EXISTS (SELECT 1 FROM orchestration_v2_projection_subagents \
               WHERE thread_id = ?1 AND origin = 'app_owned' \
                 AND (child_thread_id IS NOT NULL \
                   OR json_type(payload_json, '$.remoteChild') IS NOT NULL))",
        )?
        .query_row([command.thread_id.as_str()], |row| row.get(0))?;
    if stop_delegated && delegated && !deleted {
        let mut request = json!({ "type": "delegated-tasks.stop" });
        if let Some(reason) = reason {
            request["reason"] = json!(reason);
        }
        plan.effects.push(Effect {
            id: format!("effect:{}:delegated-tasks.stop", command.command_id),
            request,
        });
    }
    Ok(Ok(plan))
}

pub(super) enum Interrupt {
    Decided(Decided),
    Unchanged {
        run_id: Option<String>,
        status: String,
    },
}

/// Select and interrupt within the command transaction, so a run ending and advancing
/// its queue cannot change the target of an explicit interruption.
pub(super) fn interrupt_run(
    transaction: &Transaction<'_>,
    command: &Command,
    requested: Option<&str>,
    reason: &str,
    live_sessions: &HashSet<String>,
    now: i64,
) -> rusqlite::Result<Interrupt> {
    let thread = match load(transaction, &command.thread_id)? {
        Ok(thread) if !thread.deleted() => thread,
        Ok(_) => return Ok(Interrupt::Decided(Err(Refusal::Missing))),
        Err(refusal) => return Ok(Interrupt::Decided(Err(refusal))),
    };
    let records = runs(transaction, &command.thread_id)?;
    if let Some(id) = requested {
        let Some(run) = records.iter().find(|run| text(run, "id") == Some(id)) else {
            return Ok(Interrupt::Decided(Err(Refusal::Failed {
                name: "ThreadManagementRunNotFoundError",
                message: format!("Run {id} was not found in thread {}.", command.thread_id),
            })));
        };
        match text(run, "status").unwrap_or_default() {
            "queued" => {
                return queued_cancel(transaction, command, id, now).map(Interrupt::Decided);
            }
            status @ ("completed" | "failed" | "cancelled" | "interrupted" | "rolled_back") => {
                return Ok(Interrupt::Unchanged {
                    run_id: Some(id.into()),
                    status: status.into(),
                });
            }
            _ => {}
        }
    }
    let active = records.iter().rfind(|run| is_active(run));
    let Some(run) = active.filter(|run| requested.is_none() || text(run, "id") == requested) else {
        return Ok(match requested {
            None => Interrupt::Unchanged {
                run_id: None,
                status: "no_active_run".into(),
            },
            Some(id) => Interrupt::Decided(Err(Refusal::Failed {
                name: "ThreadManagementThreadNotInterruptibleError",
                message: format!("Run {id} is not interruptible."),
            })),
        });
    };
    interrupt_target(
        transaction,
        Interruption {
            command,
            thread: &thread,
            runs: &records,
            run,
            reason,
            live_sessions,
            now: &iso(now),
            events: Vec::new(),
            background: false,
            stop: false,
        },
    )
    .map(Interrupt::Decided)
}

fn stop_thread(
    transaction: &Transaction<'_>,
    command: &Command,
    reason: Option<&str>,
    live_sessions: &HashSet<String>,
    now: i64,
) -> rusqlite::Result<Decided> {
    let thread = match load(transaction, &command.thread_id)? {
        Ok(thread) => thread,
        Err(refusal) => return Ok(Err(refusal)),
    };
    if thread.deleted() {
        return Ok(Ok(Plan::default()));
    }
    let thread_id = command.thread_id.as_str();
    let runs = runs(transaction, thread_id)?;
    for run in runs
        .iter()
        .filter(|run| text(run, "status") == Some("queued"))
    {
        let message = match text(run, "userMessageId") {
            Some(id) => message(transaction, thread_id, id)?,
            None => None,
        };
        if message.is_none_or(|message| {
            !starts_as_typed(&message) && !super::watches::is_monitor_wake(&message)
        }) {
            return Ok(Err(not_applied_yet(
                "stopping a thread whose queue holds an automatic message",
            )));
        }
    }
    let now_iso = iso(now);
    let reason = reason.unwrap_or(STOPPED_BY_USER);
    let mut events = Vec::new();
    let running = runs.iter().rev().find(|run| {
        matches!(
            text(run, "status"),
            Some("preparing" | "starting" | "running")
        )
    });
    // Work that outlives its turn: tool calls of other runs still open, or tasks a provider
    // thread reports. The run Stop interrupts takes its own tool calls down with it.
    let background: bool = transaction
        .prepare_cached(
            "SELECT EXISTS (SELECT 1 FROM orchestration_v2_projection_turn_items \
               WHERE thread_id = ?1 AND run_id IS NOT ?2 \
                 AND type IN ('command_execution', 'dynamic_tool', 'subagent') \
                 AND status IN ('pending', 'running', 'waiting')) \
             OR EXISTS (SELECT 1 FROM orchestration_v2_projection_provider_threads \
               WHERE thread_id = ?1 \
                 AND json_array_length(payload_json, '$.pendingBackgroundTasks') > 0)",
        )?
        .query_row(
            rusqlite::params![thread_id, running.and_then(|run| text(run, "id"))],
            |row| row.get(0),
        )?;
    // A run under way is interrupted and its background work settled after it. With nothing
    // running, Stop reaches the work through the latest run that ran, as a background subagent
    // that outlived its turn.
    let target = running.or_else(|| {
        background
            .then(|| {
                runs.iter()
                    .rev()
                    .find(|run| text(run, "status") != Some("queued"))
            })
            .flatten()
    });
    let Some(run) = target else {
        // Stop reached the thread's last run even though nothing runs.
        if let Some(executed) = latest_executed(&runs)
            && !is_active(executed)
            && executed.get("rootNodeId").is_some_and(|id| !id.is_null())
            && executed
                .get("providerThreadId")
                .is_some_and(|id| !id.is_null())
            && !stop_reached(
                transaction,
                thread_id,
                text(executed, "id").unwrap_or_default(),
            )?
        {
            events.push(scoped(
                "turn-item.updated",
                thread_id,
                text(executed, "id"),
                text(executed, "rootNodeId"),
                text(executed, "providerInstanceId"),
                &now_iso,
                interrupt_request(
                    thread_id,
                    executed,
                    &executed["providerThreadId"],
                    &Value::Null,
                    reason,
                    &now_iso,
                ),
            ));
        }
        // Native subagents left running with no item to end them: their records, nodes and
        // child threads end here.
        let stale = payloads(
            transaction,
            "SELECT payload_json FROM orchestration_v2_projection_subagents \
             WHERE thread_id = ?1 AND origin = 'provider_native' AND run_id IS NOT NULL \
               AND status IN ('pending', 'running', 'waiting') \
             ORDER BY COALESCE(started_at, ''), subagent_id",
            [thread_id],
        )?;
        let dying = stale
            .iter()
            .map(crate::turns::subagents::Dying::of_record)
            .collect();
        crate::turns::subagents::end_trees(
            transaction,
            dying,
            &mut HashSet::new(),
            &now_iso,
            &mut events,
        )?;
        if let Err(refusal) = hold_stopped(
            transaction,
            &thread,
            &command.command_id,
            &runs,
            reason,
            &now_iso,
            &mut events,
        )? {
            return Ok(Err(refusal));
        }
        return Ok(Ok(Plan {
            events,
            ..Plan::default()
        }));
    };
    if text(run, "status") == Some("preparing") {
        return Ok(Err(not_applied_yet(
            "stopping a run while its workspace is prepared",
        )));
    }
    interrupt_target(
        transaction,
        Interruption {
            command,
            thread: &thread,
            runs: &runs,
            run,
            reason,
            live_sessions,
            now: &now_iso,
            events,
            background,
            stop: true,
        },
    )
}

struct Interruption<'a> {
    command: &'a Command,
    thread: &'a Thread,
    runs: &'a [Map<String, Value>],
    run: &'a Map<String, Value>,
    reason: &'a str,
    live_sessions: &'a HashSet<String>,
    now: &'a str,
    events: Vec<Event>,
    background: bool,
    stop: bool,
}

fn interrupt_target(
    transaction: &Transaction<'_>,
    target: Interruption<'_>,
) -> rusqlite::Result<Decided> {
    let Interruption {
        command,
        thread,
        runs,
        run,
        reason,
        live_sessions,
        now: now_iso,
        mut events,
        background,
        stop,
    } = target;
    let thread_id = command.thread_id.as_str();
    let run_id = text(run, "id").unwrap_or_default();
    let instance = text(run, "providerInstanceId");
    let root = match text(run, "rootNodeId") {
        Some(id) => node(transaction, id)?,
        None => None,
    };
    let provider_thread = match text(run, "providerThreadId") {
        Some(id) => provider_thread(transaction, id)?,
        None => None,
    };
    let (Some(root), Some(provider_thread)) = (root, provider_thread) else {
        if !stop {
            return Ok(Err(Refusal::Dispatch(format!(
                "Run {run_id} is not interruptible."
            ))));
        }
        return Ok(Err(not_applied(
            "stopping a run whose root node or provider thread is missing",
            "not ported",
        )));
    };
    let run_running = text(run, "status") == Some("running");
    // `hasBackgroundWork`: the run is the latest that is not queued, and work is left.
    let has_background = background
        && runs
            .iter()
            .rev()
            .find(|candidate| text(candidate, "status") != Some("queued"))
            .is_some_and(|latest| text(latest, "id") == text(run, "id"));
    // A failed start has no provider turn; background work still belongs to the provider
    // thread, so Stop reaches its latest turn.
    let provider_turn = match payloads(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_provider_turns \
         WHERE thread_id = ?1 AND run_attempt_id = ?2 ORDER BY ordinal ASC",
        [thread_id, text(run, "activeAttemptId").unwrap_or_default()],
    )?
    .into_iter()
    .rev()
    .find(|turn| run_running || text(turn, "status") == Some("running") || has_background)
    {
        Some(turn) => Some(turn),
        None if has_background => payloads(
            transaction,
            "SELECT payload_json FROM orchestration_v2_projection_provider_turns \
             WHERE thread_id = ?1 AND provider_thread_id = ?2 ORDER BY ordinal ASC",
            [thread_id, text(run, "providerThreadId").unwrap_or_default()],
        )?
        .pop(),
        None => None,
    };
    let root_id = text(&root, "id");
    let request = interrupt_request(
        thread_id,
        run,
        &provider_thread["id"],
        &provider_turn
            .as_ref()
            .map_or(Value::Null, |turn| turn["id"].clone()),
        reason,
        now_iso,
    );
    let request_id = text(&request, "id").unwrap_or_default().to_owned();
    let event = |kind: &'static str, payload: Map<String, Value>| {
        scoped(
            kind,
            thread_id,
            Some(run_id),
            root_id,
            instance,
            now_iso,
            payload,
        )
    };
    let stop_remaining = |events: &mut Vec<Event>| {
        if stop {
            return hold_stopped(
                transaction,
                thread,
                &command.command_id,
                runs,
                reason,
                now_iso,
                events,
            );
        }
        let source = match text(run, "userMessageId") {
            Some(id) => message(transaction, thread_id, id)?,
            None => None,
        };
        let parent_run_id = source
            .as_ref()
            .and_then(|source| source.get("delegatedCompletion"))
            .and_then(|completion| completion["parentRunId"].as_str());
        let runs = super::delegation::completion::runs_after(transaction, thread_id, events)?;
        super::delegation::completion::dispose_cohorts(
            transaction,
            thread_id,
            &runs,
            super::delegation::completion::Disposal::Interrupt {
                run_id,
                parent_run_id,
            },
            now_iso,
            events,
        )?;
        Ok(Ok(()))
    };
    let Some(provider_turn) = provider_turn else {
        if !matches!(
            text(run, "status"),
            Some("preparing" | "starting" | "running" | "waiting")
        ) {
            return Ok(Err(Refusal::Dispatch(format!(
                "Run {run_id} is not interruptible."
            ))));
        }
        // Interrupted before its provider turn started.
        let Some(attempt) = attempt(
            transaction,
            text(run, "activeAttemptId").unwrap_or_default(),
        )?
        else {
            return Ok(Err(Refusal::Dispatch(format!(
                "Run {run_id} has no active attempt to interrupt."
            ))));
        };
        let result = ordered(&[
            (
                "id",
                json!(ids::run_signal_item(run_id, "interrupt-result")),
            ),
            ("threadId", json!(thread_id)),
            ("runId", json!(run_id)),
            ("nodeId", root["id"].clone()),
            ("providerThreadId", provider_thread["id"].clone()),
            ("providerTurnId", Value::Null),
            ("nativeItemRef", Value::Null),
            ("parentItemId", json!(request_id)),
            ("ordinal", json!(0)),
            ("status", json!("interrupted")),
            ("title", json!("Interrupted")),
            ("startedAt", json!(now_iso)),
            ("completedAt", json!(now_iso)),
            ("updatedAt", json!(now_iso)),
            ("type", json!("run_interrupt_result")),
            ("message", json!("Run interrupted before provider start")),
        ]);
        events.push(event("turn-item.updated", request));
        events.push(event("turn-item.updated", result));
        events.push(event(
            "run-attempt.updated",
            settled(&attempt, "interrupted", now_iso),
        ));
        events.push(event(
            "node.updated",
            settled(&root, "interrupted", now_iso),
        ));
        events.push(event("run.updated", settled(run, "interrupted", now_iso)));
        if let Err(refusal) = stop_remaining(&mut events)? {
            return Ok(Err(refusal));
        }
        return Ok(Ok(Plan {
            events,
            effects: Vec::new(),
            cancel_unsettled: Some((
                &["provider-turn.start", "provider-turn.restart"],
                format!("Run {run_id} was interrupted before its provider turn started."),
            )),
            ..Plan::default()
        }));
    };
    let session_id = text(&provider_thread, "providerSessionId");
    if stop && session_id.is_none() {
        return Ok(Err(Refusal::Dispatch(format!(
            "Provider thread {} has no active provider session.",
            text(&provider_thread, "id").unwrap_or_default()
        ))));
    }
    let Some(session_id) = session_id.filter(|id| live_sessions.contains(*id)) else {
        // Nothing is left to stop, and no terminal will come: the run settles here.
        let reason = text(&request, "message").unwrap_or_default().to_owned();
        events.push(event("turn-item.updated", request));
        if let Err(refusal) = stop_remaining(&mut events)? {
            return Ok(Err(refusal));
        }
        let mut effects = Vec::new();
        settle_interrupted(
            transaction,
            Settling {
                thread_id,
                run,
                root: &root,
                provider_turn: &provider_turn,
                provider_thread: &provider_thread,
                reason: &reason,
                now: now_iso,
            },
            &mut events,
            &mut effects,
        )?;
        settle_background_work(
            transaction,
            thread_id,
            runs,
            text(&provider_thread, "id"),
            run.get("ordinal").and_then(Value::as_i64).unwrap_or(0),
            live_sessions,
            now_iso,
            &mut events,
        )?;
        return Ok(Ok(Plan {
            events,
            effects,
            ..Plan::default()
        }));
    };
    let provider_turn_id = text(&provider_turn, "id").unwrap_or_default();
    events.push(event("turn-item.updated", request));
    if let Err(refusal) = stop_remaining(&mut events)? {
        return Ok(Err(refusal));
    }
    let mut request = json!({
        "type": "provider-turn.interrupt",
        "providerSessionId": session_id,
        "providerThreadId": provider_thread["id"],
        "providerTurnId": provider_turn_id,
    });
    if !stop {
        request["expectedRunId"] = json!(run_id);
    }
    Ok(Ok(Plan {
        events,
        effects: vec![Effect {
            id: format!(
                "effect:{}:provider-turn.interrupt:{provider_turn_id}",
                command.command_id
            ),
            request,
        }],
        ..Plan::default()
    }))
}

/// A queued run of the command's thread, or why it is not one.
fn queued_run(
    transaction: &Transaction<'_>,
    command: &Command,
    run_id: &str,
) -> rusqlite::Result<Result<Map<String, Value>, Refusal>> {
    if let Err(refusal) = load(transaction, &command.thread_id)? {
        return Ok(Err(refusal));
    }
    let run = runs(transaction, &command.thread_id)?
        .into_iter()
        .find(|run| text(run, "id") == Some(run_id) && text(run, "status") == Some("queued"));
    Ok(run.ok_or_else(|| Refusal::Dispatch(format!("Run {run_id} is not queued."))))
}

/// `dispatchQueuedRunCancel`: the run, its attempt and its root node cancelled.
pub fn queued_cancel(
    transaction: &Transaction<'_>,
    command: &Command,
    run_id: &str,
    now: i64,
) -> rusqlite::Result<Decided> {
    let run = match queued_run(transaction, command, run_id)? {
        Ok(run) => run,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let thread_id = command.thread_id.as_str();
    let queued_message = match text(&run, "userMessageId") {
        Some(id) => message(transaction, thread_id, id)?,
        None => None,
    };
    let now = iso(now);
    let mut events = Vec::new();
    if let Some(message) = queued_message {
        if message
            .get("context")
            .is_some_and(|context| context.get("guest").is_some())
        {
            return Ok(Err(not_applied(
                "cancelling a guest's message",
                "guest links are not ported",
            )));
        }
        if message.contains_key("delegatedCompletion") {
            // Interrupt also selects queued runs here. Only explicit cancellation dismisses a wake.
            if !matches!(command.kind, Kind::QueuedRunCancel { .. }) {
                return Ok(Err(not_applied(
                    "interrupting a delegated result's wake",
                    "cancel the queued run instead",
                )));
            }
            let Some(disposal) = super::delegation::completion::dispose_queued_wake(
                transaction,
                thread_id,
                &run,
                &message,
                &now,
            )?
            else {
                return Ok(Err(Refusal::Dispatch(format!(
                    "Run {run_id} no longer matches the pending delegated results."
                ))));
            };
            events = disposal;
        }
    }
    events.extend(cancellation(transaction, thread_id, &run, &now)?);
    Ok(Ok(Plan {
        events,
        ..Plan::default()
    }))
}

/// `queuedRunCancellationEvents`.
pub(crate) fn cancellation(
    transaction: &Transaction<'_>,
    thread_id: &str,
    run: &Map<String, Value>,
    now: &str,
) -> rusqlite::Result<Vec<Event>> {
    let run_id = text(run, "id");
    let instance = text(run, "providerInstanceId");
    let root = match text(run, "rootNodeId") {
        Some(id) => node(transaction, id)?,
        None => None,
    };
    let attempt = match text(run, "activeAttemptId") {
        Some(id) => attempt(transaction, id)?,
        None => None,
    };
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
    if let (Some(attempt), Some(root)) = (&attempt, &root) {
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
    if let Some(root) = &root {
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
    Ok(events)
}

/// What archiving a thread cancels (`thread.archive`): its queued and preparing runs, the
/// workspace preparation still running for one, and their attempts and nodes under way.
pub(crate) fn archive_cancellation(
    transaction: &Transaction<'_>,
    thread_id: &str,
    now: &str,
) -> rusqlite::Result<Vec<Event>> {
    cancel_runs(transaction, thread_id, &["queued", "preparing"], true, now)
}

/// What deleting a thread cancels (`planThreadDeletion`): its runs that have not ended, their
/// attempts and nodes under way, and the questions nobody answered.
pub(crate) fn deletion_cancellation(
    transaction: &Transaction<'_>,
    thread_id: &str,
    now: &str,
) -> rusqlite::Result<Vec<Event>> {
    let mut events = cancel_runs(
        transaction,
        thread_id,
        &["preparing", "queued", "starting", "running", "waiting"],
        false,
        now,
    )?;
    let requests: Vec<String> = transaction
        .prepare_cached(
            "SELECT payload_json FROM orchestration_v2_projection_runtime_requests \
             WHERE thread_id = ?1 AND status = 'pending' \
             ORDER BY created_at ASC, runtime_request_id ASC",
        )?
        .query_map([thread_id], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for request in requests {
        let mut payload: Map<String, Value> = serde_json::from_str(&request).unwrap_or_default();
        let node_id = text(&payload, "nodeId").map(str::to_owned);
        payload.insert("status".into(), json!("cancelled"));
        payload.insert(
            "responseCapability".into(),
            json!({ "type": "not_resumable", "reason": "The thread was deleted." }),
        );
        payload.insert("resolvedAt".into(), json!(now));
        events.push(scoped(
            "runtime-request.updated",
            thread_id,
            None,
            node_id.as_deref(),
            None,
            now,
            payload,
        ));
    }
    Ok(events)
}

/// The runs of `statuses` cancelled, with the workspace preparation of a preparing one when
/// `preparation`, and their attempts and nodes under way.
fn cancel_runs(
    transaction: &Transaction<'_>,
    thread_id: &str,
    statuses: &[&str],
    preparation: bool,
    now: &str,
) -> rusqlite::Result<Vec<Event>> {
    let runs = runs(transaction, thread_id)?;
    let cancelled: Vec<&Map<String, Value>> = runs
        .iter()
        .filter(|run| text(run, "status").is_some_and(|status| statuses.contains(&status)))
        .collect();
    let ids: Vec<&str> = cancelled.iter().filter_map(|run| text(run, "id")).collect();
    let instance_of = |run_id: Option<&str>| {
        cancelled
            .iter()
            .find(|run| text(run, "id") == run_id)
            .and_then(|run| text(run, "providerInstanceId"))
    };
    let mut events = Vec::new();
    for run in &cancelled {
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
    let listed = json!(ids).to_string();
    let rows = |sql: &str| -> rusqlite::Result<Vec<Map<String, Value>>> {
        transaction
            .prepare_cached(sql)?
            .query_map(rusqlite::params![thread_id, listed], |row| {
                row.get::<_, String>(0)
            })?
            .map(|row| row.map(|payload| serde_json::from_str(&payload).unwrap_or_default()))
            .collect()
    };
    for run in cancelled
        .iter()
        .filter(|run| preparation && text(run, "status") == Some("preparing"))
    {
        let run_id = text(run, "id");
        let item = rows(
            "SELECT payload_json FROM orchestration_v2_projection_turn_items \
             WHERE thread_id = ?1 AND run_id IN (SELECT value FROM json_each(?2)) \
               AND type = 'command_execution' ORDER BY ordinal ASC, turn_item_id ASC",
        )?
        .into_iter()
        .find(|item| {
            text(item, "runId") == run_id
                && text(item, "input") == Some(crate::turns::intake::WORKSPACE_PREPARATION_INPUT)
                && text(item, "status") == Some("running")
        });
        if let Some(mut item) = item {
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
    for attempt in rows(
        "SELECT payload_json FROM orchestration_v2_projection_run_attempts \
         WHERE thread_id = ?1 AND run_id IN (SELECT value FROM json_each(?2)) \
           AND status IN ('pending', 'running') ORDER BY run_id ASC, attempt_ordinal ASC",
    )? {
        let run_id = text(&attempt, "runId").map(str::to_owned);
        events.push(scoped(
            "run-attempt.updated",
            thread_id,
            run_id.as_deref(),
            text(&attempt, "rootNodeId"),
            instance_of(run_id.as_deref()),
            now,
            settled(&attempt, "cancelled", now),
        ));
    }
    for node in rows(
        "SELECT payload_json FROM orchestration_v2_projection_nodes \
         WHERE thread_id = ?1 AND run_id IN (SELECT value FROM json_each(?2)) \
           AND status IN ('pending', 'running', 'waiting') \
         ORDER BY COALESCE(started_at, ''), node_id ASC",
    )? {
        let run_id = text(&node, "runId").map(str::to_owned);
        events.push(scoped(
            "node.updated",
            thread_id,
            run_id.as_deref(),
            text(&node, "id"),
            instance_of(run_id.as_deref()),
            now,
            settled(&node, "cancelled", now),
        ));
    }
    Ok(events)
}

/// `dispatchQueuedRunEdit` of the text, and of the composer context when one is sent.
pub fn queued_edit(
    transaction: &Transaction<'_>,
    command: &Command,
    run_id: &str,
    new_text: &str,
    context: Option<&Value>,
    now: i64,
) -> rusqlite::Result<Decided> {
    if js_trim(new_text).is_empty() {
        return Ok(Err(Refusal::Dispatch(format!(
            "Queued run {run_id} cannot be edited to an empty message."
        ))));
    }
    let run = match queued_run(transaction, command, run_id)? {
        Ok(run) => run,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let thread_id = command.thread_id.as_str();
    let Some(queued_message) = (match text(&run, "userMessageId") {
        Some(id) => message(transaction, thread_id, id)?,
        None => None,
    }) else {
        return Ok(Err(Refusal::Dispatch(format!(
            "Queued run {run_id} has no user message."
        ))));
    };
    if queued_message.contains_key("delegatedCompletion")
        || queued_message.contains_key("notification")
    {
        return Ok(Err(Refusal::Dispatch(
            "Automatic completion deliveries cannot be edited.".to_owned(),
        )));
    }
    if queued_message
        .get("context")
        .is_some_and(|context| context.get("guest").is_some())
    {
        return Ok(Err(Refusal::Dispatch(
            "A guest's message cannot be edited. Cancel it instead.".to_owned(),
        )));
    }
    if run.contains_key("outputSchema") {
        return Ok(Err(not_applied(
            "editing a run that owes a result",
            "requested results come with the orchestration tools, not ported",
        )));
    }
    let now_iso = iso(now);
    let instance = text(&run, "providerInstanceId");
    let root_id = text(&run, "rootNodeId");
    let mut events = Vec::new();
    // A parked steer edited into a command waits for its own turn instead.
    let attachments = queued_message
        .get("attachments")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    if run.contains_key("steerWhenReadyRunId")
        && crate::turns::commands::is_slash_command(new_text, attachments)
    {
        let mut unparked = run.clone();
        unparked.shift_remove("steerWhenReadyRunId");
        events.push(scoped(
            "run.updated",
            thread_id,
            Some(run_id),
            root_id,
            instance,
            &now_iso,
            unparked,
        ));
    }
    let mut edited = queued_message.clone();
    edited.insert("text".into(), json!(new_text));
    crate::composer_context::insert(&mut edited, context);
    edited.insert("updatedAt".into(), json!(now_iso));
    events.push(scoped(
        "message.updated",
        thread_id,
        Some(run_id),
        root_id,
        instance,
        &now_iso,
        edited,
    ));
    let item = payload(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_turn_items \
         WHERE thread_id = ?1 AND type = 'user_message' \
           AND json_extract(payload_json, '$.messageId') = ?2 LIMIT 1",
        [thread_id, text(&queued_message, "id").unwrap_or_default()],
    )?;
    if let Some(mut item) = item {
        item.insert("text".into(), json!(new_text));
        crate::composer_context::insert(&mut item, context);
        item.insert("updatedAt".into(), json!(now_iso));
        events.push(scoped(
            "turn-item.updated",
            thread_id,
            Some(run_id),
            root_id,
            instance,
            &now_iso,
            item,
        ));
    }
    Ok(Ok(Plan {
        events,
        ..Plan::default()
    }))
}

/// `queue.resume` and `queued-run.start`: every queued run released. The run starts after the
/// command commits (`turns::queue`).
pub fn queue_resume(
    transaction: &Transaction<'_>,
    command: &Command,
    selected: Option<&str>,
    now: i64,
) -> rusqlite::Result<Decided> {
    let thread = match load(transaction, &command.thread_id)? {
        Ok(thread) => thread,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let thread_id = command.thread_id.as_str();
    if thread.archived() || thread.deleted() {
        return Ok(Err(Refusal::Dispatch(format!(
            "Thread {thread_id} is not active."
        ))));
    }
    let runs = runs(transaction, thread_id)?;
    if let Some(selected) = selected {
        let run = runs
            .iter()
            .find(|run| text(run, "id") == Some(selected) && text(run, "status") == Some("queued"));
        let selected_message = match run.and_then(|run| text(run, "userMessageId")) {
            Some(id) => message(transaction, thread_id, id)?,
            None => None,
        };
        let startable = selected_message.is_some_and(|message| {
            !message.contains_key("delegatedCompletion") && !message.contains_key("notification")
        });
        if !startable || runs.iter().any(is_active) {
            return Ok(Err(Refusal::Dispatch(
                "A queued user message can only be sent now while the thread is stopped."
                    .to_owned(),
            )));
        }
    }
    if usage_limited(transaction, &runs)? {
        return Ok(Err(not_applied_yet("resuming a queue a usage limit holds")));
    }
    let now_iso = iso(now);
    let queued: Vec<&Map<String, Value>> = runs
        .iter()
        .filter(|run| text(run, "status") == Some("queued"))
        .collect();
    if queued.is_empty() {
        let mut event = match thread_event("thread.metadata-updated", &thread, &now_iso) {
            Ok(event) => event,
            Err(refusal) => return Ok(Err(refusal)),
        };
        event.provider_instance_id = None;
        return Ok(Ok(Plan {
            events: vec![event],
            ..Plan::default()
        }));
    }
    Ok(Ok(Plan {
        events: queued
            .into_iter()
            .map(|run| hold_event(thread_id, run, false, &now_iso))
            .collect(),
        ..Plan::default()
    }))
}

/// What `settle_interrupted` settles.
struct Settling<'a> {
    thread_id: &'a str,
    run: &'a Map<String, Value>,
    root: &'a Map<String, Value>,
    provider_turn: &'a Map<String, Value>,
    provider_thread: &'a Map<String, Value>,
    reason: &'a str,
    now: &'a str,
}

/// `settleInterruptedRun`: a Stop with no terminal to ingest, as when the provider session is
/// gone, settles the run itself. Its turn, attempt and open nodes are interrupted, its
/// streaming messages stop, its open answers and runtime requests are closed, and its
/// checkpoint is captured, and its provider-native subagents end with it.
fn settle_interrupted(
    transaction: &Transaction<'_>,
    settling: Settling<'_>,
    events: &mut Vec<Event>,
    effects: &mut Vec<Effect>,
) -> rusqlite::Result<()> {
    let Settling {
        thread_id,
        run,
        root,
        provider_turn,
        provider_thread,
        reason,
        now,
    } = settling;
    let Some(attempt) = attempt(
        transaction,
        text(provider_turn, "runAttemptId").unwrap_or_default(),
    )?
    else {
        return Ok(());
    };
    if text(run, "activeAttemptId") != text(&attempt, "id")
        || text(run, "status") != Some("running")
        || text(&attempt, "status") == Some("pending")
    {
        return Ok(());
    }
    let run_id = text(run, "id").unwrap_or_default();
    let instance = text(run, "providerInstanceId");
    let root_id = text(root, "id");
    let event = |kind: &'static str, node: Option<&str>, payload: Map<String, Value>| {
        scoped(kind, thread_id, Some(run_id), node, instance, now, payload)
    };
    if text(provider_turn, "status") == Some("running") {
        events.push(event(
            "provider-turn.updated",
            root_id,
            settled(provider_turn, "interrupted", now),
        ));
    }
    if text(&attempt, "status") == Some("running") {
        events.push(event(
            "run-attempt.updated",
            root_id,
            settled(&attempt, "interrupted", now),
        ));
    }
    if text(provider_thread, "status") == Some("active")
        && provider_thread.get("lastRunOrdinal") == run.get("ordinal")
    {
        let mut idle = provider_thread.clone();
        idle.insert("status".into(), json!("idle"));
        idle.insert("updatedAt".into(), json!(now));
        let mut updated = event("provider-thread.updated", root_id, idle);
        updated.driver = text(provider_thread, "driver").map(str::to_owned);
        events.push(updated);
    }
    for mut message in payloads(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_messages \
         WHERE thread_id = ?1 AND run_id = ?2 AND json_extract(payload_json, '$.streaming') = 1",
        [thread_id, run_id],
    )? {
        message.insert("streaming".into(), json!(false));
        message.insert("updatedAt".into(), json!(now));
        let node = text(&message, "nodeId")
            .map(str::to_owned)
            .or(root_id.map(str::to_owned));
        events.push(event("message.updated", node.as_deref(), message));
    }
    // `cascadeTerminalizeRunOwnedSubagents`: the run's provider-native subagents with their
    // nodes, its other open nodes, its streaming answers and the requests it waits on. A
    // delegated task's node stays: its child thread settles it.
    let subagents = payloads(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_subagents \
         WHERE thread_id = ?1 AND run_id = ?2 AND origin <> 'app_owned' \
         ORDER BY COALESCE(started_at, ''), subagent_id",
        [thread_id, run_id],
    )?;
    let delegated: HashSet<String> = payloads(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_subagents \
         WHERE thread_id = ?1 AND run_id = ?2 AND origin = 'app_owned'",
        [thread_id, run_id],
    )?
    .iter()
    .filter_map(|task| text(task, "id").map(str::to_owned))
    .collect();
    let nodes: Vec<Map<String, Value>> = payloads(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_nodes \
         WHERE thread_id = ?1 AND run_id = ?2 AND status IN ('pending', 'running', 'waiting')",
        [thread_id, run_id],
    )?
    .into_iter()
    .filter(|node| text(node, "id").is_none_or(|id| !delegated.contains(id)))
    .collect();
    let node_of = |id: &str| nodes.iter().find(|node| text(node, "id") == Some(id));
    let mut ended_nodes = HashSet::new();
    for subagent in &subagents {
        let id = text(subagent, "id").unwrap_or_default();
        if matches!(
            text(subagent, "status"),
            Some("pending" | "running" | "waiting")
        ) {
            let mut payload = settled(subagent, "interrupted", now);
            payload.insert("updatedAt".into(), json!(now));
            let mut ended = scoped(
                "subagent.updated",
                text(subagent, "threadId").unwrap_or(thread_id),
                Some(run_id),
                Some(id),
                text(subagent, "providerInstanceId"),
                now,
                payload,
            );
            ended.driver = text(subagent, "driver").map(str::to_owned);
            events.push(ended);
        }
        if let Some(node) = node_of(id) {
            ended_nodes.insert(id.to_owned());
            events.push(event(
                "node.updated",
                Some(id),
                settled(node, "interrupted", now),
            ));
        }
    }
    for node in &nodes {
        let id = text(node, "id").map(str::to_owned);
        if id.as_ref().is_some_and(|id| ended_nodes.contains(id)) {
            continue;
        }
        events.push(event(
            "node.updated",
            id.as_deref(),
            settled(node, "interrupted", now),
        ));
    }
    for mut item in payloads(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_turn_items \
         WHERE thread_id = ?1 AND run_id = ?2 \
           AND ((type IN ('assistant_message', 'reasoning') \
                 AND status IN ('pending', 'running', 'waiting')) \
             OR (type IN ('approval_request', 'user_input_request') AND status = 'waiting'))",
        [thread_id, run_id],
    )? {
        if item.contains_key("streaming") {
            item.insert("streaming".into(), json!(false));
        }
        item.insert("status".into(), json!("interrupted"));
        item.insert("completedAt".into(), json!(now));
        item.insert("updatedAt".into(), json!(now));
        let node = text(&item, "nodeId").map(str::to_owned);
        events.push(event("turn-item.updated", node.as_deref(), item));
    }
    for mut request in payloads(
        transaction,
        "SELECT request.payload_json FROM orchestration_v2_projection_runtime_requests AS request \
         JOIN orchestration_v2_projection_nodes AS node ON node.node_id = request.node_id \
         WHERE request.thread_id = ?1 AND node.run_id = ?2 AND request.status = 'pending'",
        [thread_id, run_id],
    )? {
        request.insert("status".into(), json!("cancelled"));
        request.insert("resolvedAt".into(), json!(now));
        request.insert(
            "responseCapability".into(),
            json!({ "type": "not_resumable", "reason": "The run was interrupted." }),
        );
        let node = text(&request, "nodeId").map(str::to_owned);
        events.push(event("runtime-request.updated", node.as_deref(), request));
    }
    let ordinal = run.get("ordinal").and_then(Value::as_i64).unwrap_or(0);
    events.push(event(
        "turn-item.updated",
        root_id,
        ordered(&[
            (
                "id",
                json!(ids::run_signal_item(run_id, "interrupt-result")),
            ),
            ("threadId", json!(thread_id)),
            ("runId", json!(run_id)),
            ("nodeId", root["id"].clone()),
            ("providerThreadId", provider_thread["id"].clone()),
            (
                "providerTurnId",
                root.get("providerTurnId").cloned().unwrap_or(Value::Null),
            ),
            ("nativeItemRef", Value::Null),
            (
                "parentItemId",
                json!(ids::run_signal_item(run_id, "interrupt-request")),
            ),
            ("ordinal", json!(ordinal * 100 + 98)),
            ("status", json!("interrupted")),
            ("title", json!("Interrupted")),
            ("startedAt", json!(now)),
            ("completedAt", json!(now)),
            ("updatedAt", json!(now)),
            ("type", json!("run_interrupt_result")),
            ("message", json!(reason)),
        ]),
    ));
    let mut finished = settled(run, "interrupted", now);
    finished.shift_remove("delegatedCompletion");
    events.push(event("run.updated", root_id, finished));
    if let Some(scope_id) = text(root, "checkpointScopeId") {
        effects.push(Effect {
            id: format!("effect:checkpoint.capture:{run_id}"),
            request: json!({
                "type": "checkpoint.capture",
                "runId": run_id,
                "scopeId": scope_id,
            }),
        });
    }
    Ok(())
}

/// `settleBackgroundWork` after a Stop: the background work of the runs up to the stopped one
/// is interrupted, and its provider threads' task lists cleared, unless a live session still
/// runs it.
#[allow(clippy::too_many_arguments)]
fn settle_background_work(
    transaction: &Transaction<'_>,
    thread_id: &str,
    runs: &[Map<String, Value>],
    stopped_provider_thread: Option<&str>,
    through_ordinal: i64,
    live_sessions: &HashSet<String>,
    now: &str,
    events: &mut Vec<Event>,
) -> rusqlite::Result<()> {
    let provider_threads = payloads(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_provider_threads \
         WHERE thread_id = ?1",
        [thread_id],
    )?;
    let live = |id: Option<&str>| {
        provider_threads
            .iter()
            .find(|thread| text(thread, "id") == id)
            .and_then(|thread| text(thread, "providerSessionId"))
            .is_some_and(|session| live_sessions.contains(session))
    };
    let run_of = |id: Option<&str>| runs.iter().find(|run| text(run, "id") == id);
    let mut child_threads = HashSet::new();
    for mut item in payloads(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_turn_items \
         WHERE thread_id = ?1 AND type IN ('command_execution', 'dynamic_tool', 'subagent') \
           AND status IN ('pending', 'running', 'waiting')",
        [thread_id],
    )? {
        let run = run_of(text(&item, "runId"));
        if run.is_some_and(|run| {
            text(run, "status") == Some("rolled_back")
                || run.get("ordinal").and_then(Value::as_i64).unwrap_or(0) > through_ordinal
        }) {
            continue;
        }
        let provider_thread = text(&item, "providerThreadId");
        if provider_thread.is_some()
            && provider_thread != stopped_provider_thread
            && live(provider_thread)
        {
            continue;
        }
        item.insert("status".into(), json!("interrupted"));
        item.insert("completedAt".into(), json!(now));
        item.insert("updatedAt".into(), json!(now));
        let (run_id, node_id) = (
            text(&item, "runId").map(str::to_owned),
            text(&item, "nodeId").map(str::to_owned),
        );
        let dying = (text(&item, "type") == Some("subagent"))
            .then(|| crate::turns::subagents::Dying::of_item(&item));
        events.push(scoped(
            "turn-item.updated",
            thread_id,
            run_id.as_deref(),
            node_id.as_deref(),
            run.and_then(|run| text(run, "providerInstanceId")),
            now,
            item,
        ));
        // A native subagent died with the process too.
        if let Some(dying) = dying {
            crate::turns::subagents::end_trees(
                transaction,
                vec![dying],
                &mut child_threads,
                now,
                events,
            )?;
        }
    }
    for provider_thread in &provider_threads {
        let tasks = provider_thread
            .get("pendingBackgroundTasks")
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        let id = text(provider_thread, "id");
        // The stopped thread's session is gone, so nothing still reports its work.
        if tasks == 0 || (id != stopped_provider_thread && live(id)) {
            continue;
        }
        let mut cleared = provider_thread.clone();
        let ended = text(provider_thread, "status") == Some("active")
            && provider_thread
                .get("lastRunOrdinal")
                .and_then(Value::as_i64)
                .is_some_and(|last| last <= through_ordinal);
        if ended {
            cleared.insert("status".into(), json!("idle"));
        }
        cleared.insert("pendingBackgroundTasks".into(), json!([]));
        cleared.insert("updatedAt".into(), json!(now));
        let mut updated = scoped(
            "provider-thread.updated",
            thread_id,
            None,
            None,
            text(provider_thread, "providerInstanceId"),
            now,
            cleared,
        );
        updated.driver = text(provider_thread, "driver").map(str::to_owned);
        events.push(updated);
    }
    Ok(())
}

/// `thread.background-work.settle` after an interrupt (`dispatchBackgroundWorkSettle`): a run
/// the interrupt did not settle through its stream settles here, then the background work of
/// the runs up to it is interrupted, unless a newer run started since. A single subagent's Stop
/// (`subagent.stop`), whose settle names it, is not sent by tern. A stopped provider thread's task list is
/// cleared without asking its session whether work is left, since Stop asked it to restart its
/// runtime.
pub fn background_settle(
    transaction: &Transaction<'_>,
    command: &Command,
    provider_thread_id: &str,
    provider_turn_id: &str,
    live_sessions: &HashSet<String>,
    now: i64,
) -> rusqlite::Result<Decided> {
    if let Err(refusal) = load(transaction, &command.thread_id)? {
        return Ok(Err(refusal));
    }
    let thread_id = command.thread_id.as_str();
    let provider_turn = payload(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_provider_turns \
         WHERE thread_id = ?1 AND provider_turn_id = ?2",
        [thread_id, provider_turn_id],
    )?;
    let attempt_id = provider_turn
        .as_ref()
        .and_then(|turn| text(turn, "runAttemptId"))
        .unwrap_or_default();
    let stopped_run_id = attempt(transaction, attempt_id)?
        .and_then(|attempt| text(&attempt, "runId").map(str::to_owned));
    let runs = runs(transaction, thread_id)?;
    let Some(stopped) = runs
        .iter()
        .find(|run| stopped_run_id.is_some() && text(run, "id") == stopped_run_id.as_deref())
    else {
        return Ok(Ok(Plan::default()));
    };
    if is_active(stopped) && text(stopped, "activeAttemptId") != Some(attempt_id) {
        return Ok(Ok(Plan::default()));
    }
    let now_iso = iso(now);
    let mut events = Vec::new();
    let mut effects = Vec::new();
    if let Some(provider_turn) = &provider_turn
        && text(stopped, "status") == Some("running")
    {
        let root = match text(stopped, "rootNodeId") {
            Some(id) => node(transaction, id)?,
            None => None,
        };
        let provider_thread = match text(stopped, "providerThreadId") {
            Some(id) => provider_thread(transaction, id)?,
            None => None,
        };
        if let (Some(root), Some(provider_thread)) = (root, provider_thread) {
            // `runInterruptReason`: the reason Stop gave.
            let reason: Option<String> = transaction
                .prepare_cached(
                    "SELECT json_extract(payload_json, '$.message') \
                     FROM orchestration_v2_projection_turn_items \
                     WHERE thread_id = ?1 AND run_id = ?2 AND type = 'run_interrupt_request' \
                     ORDER BY ordinal DESC LIMIT 1",
                )?
                .query_row(
                    [thread_id, text(stopped, "id").unwrap_or_default()],
                    |row| row.get(0),
                )
                .optional()?
                .flatten();
            settle_interrupted(
                transaction,
                Settling {
                    thread_id,
                    run: stopped,
                    root: &root,
                    provider_turn,
                    provider_thread: &provider_thread,
                    reason: reason.as_deref().unwrap_or(STOPPED_BY_USER),
                    now: &now_iso,
                },
                &mut events,
                &mut effects,
            )?;
        }
    }
    // A new turn may have started since Stop; its work is not this Stop's.
    let newer = runs.iter().any(|run| {
        run["ordinal"].as_i64() > stopped["ordinal"].as_i64()
            && text(run, "status") != Some("queued")
            && (is_active(run) || text(run, "startedAt").is_some())
    });
    if !newer {
        settle_background_work(
            transaction,
            thread_id,
            &runs,
            Some(provider_thread_id),
            stopped.get("ordinal").and_then(Value::as_i64).unwrap_or(0),
            live_sessions,
            &now_iso,
            &mut events,
        )?;
    }
    Ok(Ok(Plan {
        events,
        effects,
        ..Plan::default()
    }))
}
