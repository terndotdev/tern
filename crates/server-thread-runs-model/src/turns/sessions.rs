//! What letting go of a provider session decides, ported from `ProviderSessionManager.ts`.
//!
//! - **Idle release.** A session is released after it stayed idle for `idleTimeoutFor`: 2
//!   minutes for a driver with native resume, 30 for one without, such as the ACP agents, or the
//!   time the server set for every driver (`idle_timeout`).
//! - **The record.** A released session is recorded `stopped`, without its startup phase, since
//!   when its agent was silent or its last error (`released`).
//! - **Requests.** The approvals and questions it asked that nobody answered expire, no longer
//!   answerable, with their nodes and items cancelled (`expired`).
//! - **Background work.** When its background tasks and tool calls end with its process, its
//!   release clears each provider thread's task list (`cleared_tasks`) and interrupts the tool
//!   calls the process started (`started_before`, `interrupted_tool_call`).
//! - **Model selection.** A model change reaches only the turn it was queued for
//!   (`targets_running_turn`).
//!
//! `tern-server-threads`' `turns::sessions` holds the sessions, reads the rows each decision asks
//! for and writes what comes back.

use std::time::Duration;

use jiff::Timestamp;
use serde_json::{Map, Value, json};

use super::domain::Domain;

type Record = Map<String, Value>;

/// `DEFAULT_IDLE_TIMEOUT_MS`.
pub const IDLE_TIMEOUT: Duration = Duration::from_secs(2 * 60);
/// `NO_NATIVE_RESUME_IDLE_TIMEOUT_MS`: a released session comes back as a summary of the
/// thread, so it stays longer.
pub const NO_NATIVE_RESUME_IDLE_TIMEOUT: Duration = Duration::from_secs(30 * 60);

/// Whether the session, as its adapter reports it, resumes its native thread.
pub fn supports_native_resume(reported: &Record) -> bool {
    reported["capabilities"]["turns"]["supportsNativeResume"] == true
}

/// `idleTimeoutFor`: how long an idle session stays. The time the server set wins; else
/// `native_resume`, asked only then, says whether the session resumes its native thread. Never
/// shorter than a millisecond.
pub fn idle_timeout(set: Option<Duration>, native_resume: impl FnOnce() -> bool) -> Duration {
    set.unwrap_or_else(|| {
        if native_resume() {
            IDLE_TIMEOUT
        } else {
            NO_NATIVE_RESUME_IDLE_TIMEOUT
        }
    })
    .max(Duration::from_millis(1))
}

/// `writeReleasedSessionEvents`' payload: the session as it opened, stopped.
pub fn released(mut payload: Record, now: &str) -> Record {
    payload.shift_remove("startupPhase");
    payload.shift_remove("startupPhaseThreadId");
    payload.shift_remove("silentSince");
    payload.insert("status".into(), json!("stopped"));
    if payload.contains_key("extensionStatuses") {
        payload.insert("extensionStatuses".into(), json!([]));
    }
    payload.insert("updatedAt".into(), json!(now));
    payload.insert("lastError".into(), Value::Null);
    payload
}

/// `writeReleasedRuntimeRequestEvents` for one request a released session asked that nobody
/// answered: it expires, no longer answerable, and its stored node and item are cancelled.
pub fn expired(
    thread_id: &str,
    driver: &str,
    request: Record,
    node: Option<Record>,
    item: Option<Record>,
    now: &str,
) -> Vec<Domain> {
    let event = |kind: &'static str, run: Option<&Value>, node: Option<&Value>, payload| Domain {
        kind,
        thread_id: thread_id.to_owned(),
        run_id: run.and_then(Value::as_str).map(str::to_owned),
        node_id: node.and_then(Value::as_str).map(str::to_owned),
        driver: Some(driver.to_owned()),
        occurred_at: now.to_owned(),
        payload,
        ..Domain::default()
    };
    let mut events = Vec::new();
    let mut expired = request.clone();
    expired.insert("status".into(), json!("expired"));
    expired.insert(
        "responseCapability".into(),
        json!({
            "type": "not_resumable",
            "reason": "Provider session was closed before this runtime request was resolved.",
        }),
    );
    expired.insert("resolvedAt".into(), json!(now));
    events.push(event(
        "runtime-request.updated",
        None,
        Some(&request["nodeId"]),
        expired,
    ));
    if let Some(mut node) = node {
        node.insert("status".into(), json!("cancelled"));
        node.insert("completedAt".into(), json!(now));
        let (run, id) = (node["runId"].clone(), node["id"].clone());
        events.push(event("node.updated", Some(&run), Some(&id), node));
    }
    if let Some(mut item) = item {
        item.insert("status".into(), json!("cancelled"));
        item.insert("completedAt".into(), json!(now));
        item.insert("updatedAt".into(), json!(now));
        let (run, node) = (item["runId"].clone(), item["nodeId"].clone());
        events.push(event("turn-item.updated", Some(&run), Some(&node), item));
    }
    events
}

/// `writeReleasedRosterEvents`: a dead process cannot report its tasks' ends, and a stale list
/// keeps the thread waiting, so a provider thread that lists tasks has its list cleared.
pub fn cleared_tasks(thread_id: &str, provider_thread: &Record, now: &str) -> Option<Domain> {
    let listed = provider_thread
        .get("pendingBackgroundTasks")
        .and_then(Value::as_array)
        .is_some_and(|tasks| !tasks.is_empty());
    if !listed {
        return None;
    }
    let mut cleared = provider_thread.clone();
    cleared.insert("pendingBackgroundTasks".into(), json!([]));
    cleared.insert("updatedAt".into(), json!(now));
    Some(Domain {
        kind: "provider-thread.updated",
        thread_id: thread_id.to_owned(),
        driver: provider_thread["driver"].as_str().map(str::to_owned),
        provider_instance_id: provider_thread["providerInstanceId"]
            .as_str()
            .map(str::to_owned),
        occurred_at: now.to_owned(),
        payload: cleared,
        ..Domain::default()
    })
}

/// Whether the released process started the open item: one started after the release belongs
/// to a replacement session. An item, or a release, without a readable time counts as started
/// before.
pub fn started_before(item: &Record, released: Option<Timestamp>) -> bool {
    let started = item
        .get("startedAt")
        .filter(|at| !at.is_null())
        .or_else(|| item.get("updatedAt"))
        .and_then(Value::as_str)
        .and_then(|at| at.parse::<Timestamp>().ok());
    match (started, released) {
        (Some(started), Some(released)) => started <= released,
        _ => true,
    }
}

/// `writeReleasedToolCallEvents` for one tool call the dead process started: it is
/// interrupted, with its stored node while that is still open.
pub fn interrupted_tool_call(
    thread_id: &str,
    driver: Option<&str>,
    mut item: Record,
    node: Option<Record>,
    now: &str,
) -> Vec<Domain> {
    let text = |value: &Value| value.as_str().map(str::to_owned);
    let driver = driver.map(str::to_owned);
    let mut events = Vec::new();
    if let Some(mut node) = node.filter(|node| {
        matches!(
            node["status"].as_str(),
            Some("pending" | "running" | "waiting")
        )
    }) {
        node.insert("status".into(), json!("interrupted"));
        node.insert("completedAt".into(), json!(now));
        events.push(Domain {
            kind: "node.updated",
            thread_id: thread_id.to_owned(),
            run_id: text(&node["runId"]),
            node_id: text(&node["id"]),
            driver: driver.clone(),
            occurred_at: now.to_owned(),
            payload: node,
            ..Domain::default()
        });
    }
    item.insert("status".into(), json!("interrupted"));
    item.insert("completedAt".into(), json!(now));
    item.insert("updatedAt".into(), json!(now));
    events.push(Domain {
        kind: "turn-item.updated",
        thread_id: thread_id.to_owned(),
        run_id: text(&item["runId"]),
        node_id: text(&item["nodeId"]),
        driver,
        occurred_at: now.to_owned(),
        payload: item,
        ..Domain::default()
    });
    events
}

/// Whether a `provider-session.apply-model-selection` request targets the turn running now, on
/// the session and provider thread it was queued for.
pub fn targets_running_turn(request: &Value, session_id: &str, provider_thread_id: &str) -> bool {
    request["providerSessionId"] == session_id && request["providerThreadId"] == provider_thread_id
}
