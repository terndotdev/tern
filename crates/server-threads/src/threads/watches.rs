//! The commands that keep a thread's linked pull requests current and watched, ported from
//! `Orchestrator.ts`: `thread.pull-request.watch` (an agent's `watch_pull_request` and
//! `unwatch_pull_request`), `thread.pull-request-watch.sync` (`dispatchPullRequestWatchSync`,
//! which the watch reactor sends with what a read found, and the wake it owes),
//! `thread.pull-request-watch.checks-reopen` (after a push) and `thread.pull-request-link.sync`
//! (the sync reactor's snapshot), with their cases of the thread decider.
//!
//! A link's key is GitHub's (`tern_server_vcs::pull_requests::normalize_key`); only GitHub is
//! ported.

use rusqlite::Transaction;
use serde_json::{Map, Value, json};

use super::command::{Command, Kind};
use super::control::{latest_executed, runs};
use super::decide::{Event, Plan, Refusal, load, thread_event, unreadable};
use super::thread::{self, Thread, Unreadable, iso, parse_millis};
use crate::turns::intake::{self, Message, Providers};
use tern_server_projection::shell::schemas::PULL_REQUEST_LINK;
use tern_server_vcs::pull_requests::{Key, normalize_key};
use tern_server_wire::schema::encode;

#[cfg(test)]
mod tests;

/// `thread.pull-request.watch`.
#[derive(Debug, Clone, PartialEq)]
pub struct WatchRequest {
    pub key: Key,
    pub watching: bool,
    pub until: Option<String>,
    pub checks_pending: Option<bool>,
    /// The link a watch makes when the pull request is not linked yet.
    pub link: Option<Map<String, Value>>,
}

impl WatchRequest {
    /// The command's fields, as `OrchestrationV2ServerCommand` decodes them.
    pub fn decode(object: &Map<String, Value>) -> Option<Self> {
        let text = |key: &str| {
            let value = tern_server_wire::schema::js_trim(object.get(key)?.as_str()?);
            (!value.is_empty()).then(|| value.to_owned())
        };
        let number = object.get("number")?.as_u64().filter(|n| *n > 0)?;
        let until = match object.get("until") {
            None => None,
            Some(Value::String(until)) if until == "checks" || until == "merged" => {
                Some(until.clone())
            }
            Some(_) => return None,
        };
        let checks_pending = match object.get("checksPending") {
            None => None,
            Some(Value::Bool(pending)) => Some(*pending),
            Some(_) => return None,
        };
        let link = match object.get("link") {
            None => None,
            Some(Value::Object(link)) => {
                let url = tern_server_wire::schema::js_trim(link.get("url")?.as_str()?);
                let source = link.get("source")?.as_str()?;
                if url.is_empty()
                    || !["manual", "created", "agent", "stack", "stack-dismissed"].contains(&source)
                {
                    return None;
                }
                let mut fields = Map::new();
                fields.insert("url".into(), json!(url));
                fields.insert("source".into(), json!(source));
                if let Some(web) = link.get("repositoryWebUrl") {
                    let web = tern_server_wire::schema::js_trim(web.as_str()?);
                    if web.is_empty() {
                        return None;
                    }
                    fields.insert("repositoryWebUrl".into(), json!(web));
                }
                Some(fields)
            }
            Some(_) => return None,
        };
        Some(Self {
            key: normalize_key(&text("host")?, &text("repository")?, number),
            watching: object.get("watching")?.as_bool()?,
            until,
            checks_pending,
            link,
        })
    }
}

/// One watch a `thread.pull-request-watch.sync` records.
#[derive(Debug, Clone, PartialEq)]
pub struct WatchEntry {
    pub key: Key,
    /// The watch the read was for.
    pub started_at: String,
    /// The watch after the read, or `None` when it ends.
    pub watch: Option<Value>,
    pub checks_pending_before: Option<bool>,
    /// What an ending watch keeps instead of its last saved state.
    pub ended_watch: Option<Value>,
    pub includes_remarks: bool,
}

/// `thread.pull-request-watch.sync`: watches read together, and the wake they owe, as the
/// message it dispatches.
#[derive(Debug, Clone, PartialEq)]
pub struct WatchSync {
    pub entries: Vec<WatchEntry>,
    pub wake: Option<Box<Message>>,
}

/// `thread.pull-request-link.sync`.
#[derive(Debug, Clone, PartialEq)]
pub struct LinkSync {
    pub key: Key,
    pub snapshot: Value,
    pub stack: Value,
}

/// A wake to send with a sync: its message id, text and notification, and each pull request's
/// part when it covers several.
pub struct WakeDraft {
    pub message_id: String,
    pub text: String,
    pub notification: Value,
    pub sections: Option<Vec<Value>>,
}

/// The message a wake becomes (`dispatchMessage` in `dispatchPullRequestWatchSync`): the agent's,
/// from the server, queued behind a running turn, with a monitor notice stamped with each watch.
pub fn wake_message(entries: &[WatchEntry], draft: WakeDraft) -> Message {
    let several = entries.len() > 1;
    let stamps: Vec<Value> = entries
        .iter()
        .enumerate()
        .map(|(index, entry)| {
            let mut stamp = Map::new();
            stamp.insert("host".into(), json!(entry.key.host));
            stamp.insert("repository".into(), json!(entry.key.repository));
            stamp.insert("number".into(), json!(entry.key.number));
            stamp.insert("watchStartedAt".into(), json!(entry.started_at));
            let head = if entry.includes_remarks {
                Value::Null
            } else {
                entry
                    .watch
                    .as_ref()
                    .and_then(|watch| watch.get("headSha"))
                    .cloned()
                    .unwrap_or(Value::Null)
            };
            stamp.insert("headSha".into(), head);
            if entry.watch.is_none() {
                stamp.insert("watchEnded".into(), json!(true));
            }
            if several && let Some(section) = draft.sections.as_ref().and_then(|s| s.get(index)) {
                stamp.insert("section".into(), section.clone());
            }
            Value::Object(stamp)
        })
        .collect();
    let mut source = Map::new();
    source.insert("kind".into(), json!("monitor"));
    source.insert("pullRequest".into(), stamps[0].clone());
    if several {
        source.insert("otherPullRequests".into(), json!(stamps[1..]));
    }
    let mut notification = Map::new();
    notification.insert("source".into(), Value::Object(source));
    for key in ["outcome", "summary", "detail"] {
        if let Some(value) = draft.notification.get(key) {
            notification.insert(key.into(), value.clone());
        }
    }
    Message {
        message_id: draft.message_id,
        text: draft.text,
        attachments: Vec::new(),
        context: None,
        created_by: "agent".to_owned(),
        creation_source: "server".to_owned(),
        prepare: None,
        title_seed: None,
        queue: true,
        delivery_intent: None,
        notification: Some(Value::Object(notification)),
        delegated_completion: None,
        restart_continuation_of: None,
        manual_continuation_of: None,
        usage_limit_continuation_of: None,
        usage_limit_recovery_request_id: None,
        switch: None,
        fork: None,
        import: None,
        fresh_context: false,
        scheduled_task_id: None,
        explicit_queue: false,
        steer: None,
        sender_thread_id: None,
        explicit_steer: None,
        limit: None,
    }
}

/// `threadPullRequestsOf`: a thread's links. A thread from before links that holds only a
/// `linkedPullRequest` is not ported.
fn links_of(thread: &Thread) -> Result<Vec<Map<String, Value>>, Refusal> {
    match thread.get("pullRequests") {
        Some(Value::Array(links)) => links
            .iter()
            .map(|link| {
                link.as_object()
                    .cloned()
                    .ok_or_else(|| unreadable(Unreadable))
            })
            .collect(),
        None if thread.get("linkedPullRequest").is_none_or(Value::is_null) => Ok(Vec::new()),
        _ => Err(super::decide::not_applied_yet(
            "a thread whose pull request is only a legacy link",
        )),
    }
}

fn key_of(link: &Map<String, Value>) -> Option<Key> {
    Key::of(&Value::Object(link.clone()))
}

fn visible(link: &Map<String, Value>) -> bool {
    link.get("source").and_then(Value::as_str) != Some("stack-dismissed")
}

fn encode_link(link: Map<String, Value>) -> Result<Value, Refusal> {
    encode(&PULL_REQUEST_LINK, &Value::Object(link)).ok_or_else(|| unreadable(Unreadable))
}

/// `withPullRequestWatch`: the link with `watch`, or with its watch ended.
fn with_watch(mut link: Map<String, Value>, watch: Option<Value>) -> Map<String, Value> {
    let previous = link.shift_remove("watch");
    let ended = link.shift_remove("endedWatch");
    match watch {
        Some(watch) => {
            link.insert("watch".into(), watch);
        }
        None => {
            if let Some(ended) = previous.or(ended) {
                link.insert("endedWatch".into(), ended);
            }
        }
    }
    link
}

/// `withUntil`: `merged` holds the thread until the pull request merges; `checks` is the default
/// and is not stored.
fn with_until(watch: Value, until: Option<&str>) -> Value {
    let current = watch
        .get("until")
        .and_then(Value::as_str)
        .unwrap_or("checks");
    let Some(until) = until.filter(|until| *until != current) else {
        return watch;
    };
    let Value::Object(mut watch) = watch else {
        return watch;
    };
    if until == "merged" {
        watch.insert("until".into(), json!("merged"));
    } else {
        watch.shift_remove("until");
    }
    Value::Object(watch)
}

/// `withoutChecksAnswer`.
fn without_checks_answer(watch: Value) -> Value {
    match watch {
        Value::Object(mut watch) => {
            watch.shift_remove("checksPending");
            Value::Object(watch)
        }
        other => other,
    }
}

/// `pullRequestSnapshotEndsWatch`.
fn snapshot_ends_watch(snapshot: Option<&Value>, started_at: &str) -> bool {
    let Some(snapshot) = snapshot.filter(|snapshot| !snapshot.is_null()) else {
        return false;
    };
    match snapshot["state"].as_str() {
        Some("merged") => true,
        // A restarted watch can see a closed snapshot from before the pull request reopened.
        Some("closed") => {
            match (
                snapshot["syncedAt"].as_str().and_then(parse_millis),
                parse_millis(started_at),
            ) {
                (Some(synced), Some(started)) => synced >= started,
                _ => false,
            }
        }
        _ => false,
    }
}

fn settled_or_archived(thread: &Thread) -> bool {
    thread.settled_override() == Some("settled")
        || thread.get("settledAt").is_some_and(|at| !at.is_null())
        || thread.archived()
}

fn subagent(thread: &Thread) -> bool {
    thread
        .get("lineage")
        .is_some_and(|lineage| lineage["relationshipToParent"] == "subagent")
}

/// A new watch, carrying what the last one told so watching again repeats no news.
fn new_watch(
    existing: &Map<String, Value>,
    started_at: &str,
    checks_pending: Option<bool>,
) -> Value {
    let ended = existing.get("endedWatch").and_then(Value::as_object);
    let mut watch = Map::new();
    watch.insert("startedAt".into(), json!(started_at));
    watch.insert("headSha".into(), Value::Null);
    watch.insert("failedChecks".into(), json!([]));
    watch.insert("passed".into(), json!(false));
    watch.insert("passedChecks".into(), json!([]));
    watch.insert("conflicting".into(), json!(false));
    if let Some(ended) = ended {
        for key in [
            "headSha",
            "failedChecks",
            "passed",
            "passedChecks",
            "conflicting",
            "rebaseRequired",
        ] {
            match ended.get(key) {
                Some(value) => {
                    watch.insert(key.into(), value.clone());
                }
                None => {
                    watch.shift_remove(key);
                }
            }
        }
    }
    match ended {
        Some(ended) => {
            if let Some(baseline) = ended.get("awaitingBaseline") {
                watch.insert("awaitingBaseline".into(), baseline.clone());
            }
        }
        None => {
            watch.insert("awaitingBaseline".into(), json!("all"));
        }
    }
    for key in ["owedChecks", "awaitingApproval", "approvalAnnounced"] {
        if let Some(value) = ended.and_then(|ended| ended.get(key)) {
            watch.insert(key.into(), value.clone());
        }
    }
    // CI pending with no failure yet at the start may fail before the first read.
    let pending = match checks_pending {
        Some(pending) => pending,
        None => {
            existing
                .get("snapshot")
                .and_then(|snapshot| snapshot.get("checksState"))
                == Some(&json!("pending"))
                || ended.and_then(|ended| ended.get("checksPending")) == Some(&json!(true))
        }
    };
    if pending {
        watch.insert("checksPending".into(), json!(true));
    }
    if let Some(since) = ended.and_then(|ended| ended.get("checksAwaitedSince")) {
        watch.insert("checksAwaitedSince".into(), since.clone());
    }
    watch.insert("remarksThrough".into(), json!(started_at));
    watch.insert("remarkIds".into(), json!([]));
    watch.insert("wakes".into(), json!(0));
    Value::Object(watch)
}

/// `thread.pull-request.watch`.
pub fn decide_watch(
    transaction: &Transaction<'_>,
    command: &Command,
    request: &WatchRequest,
    now: i64,
) -> rusqlite::Result<Result<Plan, Refusal>> {
    let thread = match load(transaction, &command.thread_id)? {
        Ok(thread) => thread,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let id = &command.thread_id;
    if thread.deleted() {
        return Ok(Err(Refusal::Dispatch(format!("Thread {id} is deleted."))));
    }
    if request.watching {
        if intake::is_native_subagent(&thread) {
            return Ok(Err(Refusal::Failed {
                name: "OrchestratorSubagentThreadReadOnlyError",
                message: intake::SUBAGENT_READ_ONLY.to_owned(),
            }));
        }
        if settled_or_archived(&thread) {
            return Ok(Err(Refusal::Dispatch(format!(
                "Thread {id} is settled or archived and cannot watch pull requests."
            ))));
        }
        // Child tasks report to their parent, which owns pull request monitoring.
        if subagent(&thread) {
            return Ok(Err(Refusal::Dispatch(format!(
                "Thread {id} is a subagent; its parent thread watches pull requests."
            ))));
        }
        // An agent's watch uses the latest executed run to catch a call racing Stop.
        if request
            .link
            .as_ref()
            .is_some_and(|link| link["source"] == "agent")
        {
            let runs = runs(transaction, id)?;
            if let Some(latest) = latest_executed(&runs).and_then(|run| run.get("id"))
                && let Some(latest) = latest.as_str()
                && crate::turns::steer::stop_reached(transaction, id, latest)?
            {
                return Ok(Err(Refusal::Dispatch(format!("Thread {id} was stopped."))));
            }
        }
    }
    let now_iso = iso(now);
    let linked = match links_of(&thread) {
        Ok(links) => links,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let is_target = |link: &Map<String, Value>| key_of(link).as_ref() == Some(&request.key);
    let mut links = linked.clone();
    if request.watching
        && let Some(link) = &request.link
        && !linked.iter().any(|l| visible(l) && is_target(l))
    {
        let dismissed = linked.iter().find(|l| is_target(l));
        let mut made = Map::new();
        made.insert("host".into(), json!(request.key.host));
        made.insert("repository".into(), json!(request.key.repository));
        made.insert("number".into(), json!(request.key.number));
        made.insert("url".into(), link["url"].clone());
        if let Some(web) = link
            .get("repositoryWebUrl")
            .or_else(|| dismissed.and_then(|d| d.get("repositoryWebUrl")))
        {
            made.insert("repositoryWebUrl".into(), web.clone());
        }
        made.insert("source".into(), link["source"].clone());
        made.insert("linkedAt".into(), json!(now_iso));
        made.insert("snapshot".into(), Value::Null);
        made.insert("stack".into(), Value::Null);
        if let Some(ended) = dismissed.and_then(|d| d.get("endedWatch")) {
            made.insert("endedWatch".into(), ended.clone());
        }
        links.retain(|l| !is_target(l));
        links.push(made);
    }
    let mut updated = thread.clone();
    if let Some(index) = links.iter().position(|l| visible(l) && is_target(l)) {
        let existing = links[index].clone();
        let watch = if request.watching {
            let current = existing
                .get("watch")
                .cloned()
                .unwrap_or_else(|| new_watch(&existing, &now_iso, request.checks_pending));
            Some(with_until(current, request.until.as_deref()))
        } else {
            None
        };
        if watch.as_ref() != existing.get("watch") || links != linked {
            links[index] = with_watch(existing, watch);
            let encoded: Result<Vec<Value>, Refusal> = links.into_iter().map(encode_link).collect();
            match encoded {
                Ok(encoded) => updated.set("pullRequests", Value::Array(encoded)),
                Err(refusal) => return Ok(Err(refusal)),
            }
            updated.set("updatedAt", json!(now_iso));
        }
    }
    // Upstream commits the thread even when the watch did not change.
    Ok(
        thread_event("thread.pull-request-synced", &updated, &now_iso).map(|event| Plan {
            events: vec![event],
            ..Plan::default()
        }),
    )
}

/// `thread.pull-request-link-updated` for the link of `key` in `thread`.
fn link_updated(thread: &Thread, key: &Key, now: &str) -> Result<Event, Refusal> {
    let links = links_of(thread)?;
    let link = links
        .into_iter()
        .find(|link| key_of(link).as_ref() == Some(key))
        .ok_or_else(|| unreadable(Unreadable))?;
    let payload = match encode_link(link)? {
        Value::Object(payload) => payload,
        _ => return Err(unreadable(Unreadable)),
    };
    Ok(Event {
        kind: "thread.pull-request-link-updated",
        thread_id: thread.id().to_owned(),
        provider_instance_id: thread.provider_instance_id().map(str::to_owned),
        occurred_at: now.to_owned(),
        payload,
        thread: Some(thread.encode().map_err(unreadable)?),
        ..Event::default()
    })
}

/// The `thread.pull-request-watch.sync` case of the thread decider for one entry: the thread
/// after it, or `None` when it changes nothing.
fn sync_entry(thread: &Thread, entry: &WatchEntry) -> Result<Option<Thread>, Refusal> {
    let mut links = links_of(thread)?;
    let Some(index) = links
        .iter()
        .position(|l| visible(l) && key_of(l).as_ref() == Some(&entry.key))
    else {
        return Ok(None);
    };
    let existing = links[index].clone();
    let current = existing.get("watch");
    let started = current.and_then(|watch| watch.get("startedAt"));
    // Upstream compares the watch by identity: a read of the same watch always replaces it.
    if started != Some(&json!(entry.started_at)) {
        return Ok(None);
    }
    let watch = {
        // `syncedPullRequestWatch`: only the agent sets `until`, so a read keeps the current one.
        entry.watch.clone().map(|watch| {
            let until = current
                .and_then(|watch| watch.get("until"))
                .and_then(Value::as_str)
                .unwrap_or("checks");
            let watch = with_until(watch, Some(until));
            // A push cleared the answer while this read was in flight.
            if entry.checks_pending_before.is_none()
                || current.is_some_and(|watch| watch.get("checksPending").is_some())
            {
                watch
            } else {
                without_checks_answer(watch)
            }
        })
    };
    let mut link = existing;
    if watch.is_none()
        && let Some(ended) = &entry.ended_watch
    {
        link.insert("watch".into(), ended.clone());
    }
    links[index] = with_watch(link, watch);
    let encoded: Vec<Value> = links
        .into_iter()
        .map(encode_link)
        .collect::<Result<_, _>>()?;
    let mut updated = thread.clone();
    updated.set("pullRequests", Value::Array(encoded));
    Ok(Some(updated))
}

/// `dispatchPullRequestWatchSync`: under the lock, the watches must still be the ones read, and a
/// wake goes only to a thread that is still active.
pub fn decide_sync(
    transaction: &Transaction<'_>,
    command: &Command,
    sync: &WatchSync,
    providers: &dyn Providers,
    now: i64,
) -> rusqlite::Result<Result<Plan, Refusal>> {
    let thread = match load(transaction, &command.thread_id)? {
        Ok(thread) => thread,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let links = match links_of(&thread) {
        Ok(links) => links,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let link_for = |key: &Key| {
        links
            .iter()
            .find(|l| visible(l) && key_of(l).as_ref() == Some(key))
    };
    let inactive = thread.archived()
        || thread.settled_override() == Some("settled")
        || thread.get("settledAt").is_some_and(|at| !at.is_null())
        || intake::is_native_subagent(&thread);
    let monitor = sync
        .wake
        .as_ref()
        .and_then(|wake| wake.notification.as_ref())
        .is_some_and(|notification| notification["source"]["kind"] == "monitor");
    let outdated: Vec<bool> = sync
        .entries
        .iter()
        .map(|entry| {
            monitor
                && entry.watch.is_some()
                && snapshot_ends_watch(
                    link_for(&entry.key).and_then(|link| link.get("snapshot")),
                    &entry.started_at,
                )
        })
        .collect();
    let moved = sync.entries.iter().any(|entry| {
        link_for(&entry.key)
            .and_then(|link| link.get("watch"))
            .and_then(|watch| watch.get("startedAt"))
            != Some(&json!(entry.started_at))
    });
    if moved
        || (sync.wake.is_some() && inactive)
        || (sync.entries.len() > 1 && outdated.iter().any(|o| *o))
    {
        return Ok(Err(Refusal::Dispatch(
            "The pull request watch ended or its thread settled while it was read.".to_owned(),
        )));
    }
    if thread.deleted() {
        return Ok(Err(Refusal::Dispatch(format!(
            "Thread {} is deleted.",
            command.thread_id
        ))));
    }
    let now_iso = iso(now);
    let mut events = Vec::new();
    let mut current = thread;
    for entry in &sync.entries {
        match sync_entry(&current, entry) {
            Ok(Some(updated)) => {
                match link_updated(&updated, &entry.key, &now_iso) {
                    Ok(event) => events.push(event),
                    Err(refusal) => return Ok(Err(refusal)),
                }
                current = updated;
            }
            Ok(None) => {}
            Err(refusal) => return Ok(Err(refusal)),
        }
    }
    let mut plan = Plan {
        events,
        ..Plan::default()
    };
    let Some(wake) = sync.wake.as_ref().filter(|_| !outdated[0]) else {
        return Ok(Ok(plan));
    };
    // Intake reads the proposed watch state. Only the plan may persist that
    // state, since the outer transaction can commit a receipt for a refusal.
    let decide_wake = || {
        intake::message(
            transaction,
            &command.thread_id,
            &command.command_id,
            wake,
            providers,
            now,
        )
    };
    let decided = if let Some(event) = plan.events.last()
        && let Some(projected) = &event.thread
    {
        transaction.execute_batch("SAVEPOINT watch_wake")?;
        let decided = thread::write(transaction, projected).and_then(|()| decide_wake());
        transaction.execute_batch("ROLLBACK TO watch_wake; RELEASE watch_wake")?;
        decided
    } else {
        decide_wake()
    };
    match decided? {
        Ok(message) => {
            plan.events.extend(message.events);
            plan.effects.extend(message.effects);
            plan.cancel_unsettled = message.cancel_unsettled;
            Ok(Ok(plan))
        }
        Err(refusal) => Ok(Err(refusal)),
    }
}

/// `thread.pull-request-watch.checks-reopen`: a push can start new checks, so the thread's
/// watches forget whether checks were running.
pub fn decide_checks_reopen(
    transaction: &Transaction<'_>,
    command: &Command,
    now: i64,
) -> rusqlite::Result<Result<Plan, Refusal>> {
    let thread = match load(transaction, &command.thread_id)? {
        Ok(thread) => thread,
        Err(refusal) => return Ok(Err(refusal)),
    };
    if thread.deleted() {
        return Ok(Err(Refusal::Dispatch(format!(
            "Thread {} is deleted.",
            command.thread_id
        ))));
    }
    let links = match links_of(&thread) {
        Ok(links) => links,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let answered = |link: &Map<String, Value>| {
        link.get("watch")
            .is_some_and(|watch| watch.get("checksPending").is_some())
    };
    if !links.iter().any(answered) {
        return Ok(Ok(Plan::default()));
    }
    let mut encoded = Vec::with_capacity(links.len());
    for mut link in links {
        if answered(&link)
            && let Some(watch) = link.shift_remove("watch")
        {
            link.insert("watch".into(), without_checks_answer(watch));
        }
        match encode_link(link) {
            Ok(link) => encoded.push(link),
            Err(refusal) => return Ok(Err(refusal)),
        }
    }
    let mut updated = thread.clone();
    updated.set("pullRequests", Value::Array(encoded));
    Ok(
        thread_event("thread.pull-request-synced", &updated, &iso(now)).map(|event| Plan {
            events: vec![event],
            ..Plan::default()
        }),
    )
}

/// `thread.pull-request-link.sync`: the snapshot and stack the host answered.
pub fn decide_link_sync(
    transaction: &Transaction<'_>,
    command: &Command,
    sync: &LinkSync,
    now: i64,
) -> rusqlite::Result<Result<Plan, Refusal>> {
    let thread = match load(transaction, &command.thread_id)? {
        Ok(thread) => thread,
        Err(refusal) => return Ok(Err(refusal)),
    };
    if thread.deleted() {
        return Ok(Err(Refusal::Dispatch(format!(
            "Thread {} is deleted.",
            command.thread_id
        ))));
    }
    let mut links = match links_of(&thread) {
        Ok(links) => links,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let Some(index) = links
        .iter()
        .position(|link| key_of(link).as_ref() == Some(&sync.key))
    else {
        return Ok(Ok(Plan::default()));
    };
    links[index].insert("snapshot".into(), sync.snapshot.clone());
    links[index].insert("stack".into(), sync.stack.clone());
    let encoded: Result<Vec<Value>, Refusal> = links.into_iter().map(encode_link).collect();
    let mut updated = thread.clone();
    match encoded {
        Ok(encoded) => updated.set("pullRequests", Value::Array(encoded)),
        Err(refusal) => return Ok(Err(refusal)),
    }
    Ok(
        link_updated(&updated, &sync.key, &iso(now)).map(|event| Plan {
            events: vec![event],
            ..Plan::default()
        }),
    )
}

/// Decides the command if it is one of these.
pub fn decide(
    transaction: &Transaction<'_>,
    command: &Command,
    providers: &dyn Providers,
    now: i64,
) -> Option<rusqlite::Result<Result<Plan, Refusal>>> {
    Some(match &command.kind {
        Kind::PullRequestWatch(request) => decide_watch(transaction, command, request, now),
        Kind::PullRequestWatchSync(sync) => decide_sync(transaction, command, sync, providers, now),
        Kind::PullRequestWatchChecksReopen => decide_checks_reopen(transaction, command, now),
        Kind::PullRequestLinkSync(sync) => decide_link_sync(transaction, command, sync, now),
        _ => return None,
    })
}

/// `monitorPullRequestStamps`: the pull requests a monitor notice is about.
fn stamps_of(notification: Option<&Value>) -> Vec<Value> {
    let Some(source) = notification.and_then(|n| n.get("source")) else {
        return Vec::new();
    };
    if source["kind"] != "monitor" {
        return Vec::new();
    }
    let Some(first) = source.get("pullRequest") else {
        return Vec::new();
    };
    let mut stamps = vec![first.clone()];
    if let Some(Value::Array(others)) = source.get("otherPullRequests") {
        stamps.extend(others.iter().cloned());
    }
    stamps
}

/// What a queued wake's staleness reads of its thread: the links, and the stamps of the final
/// notices its messages carry.
struct WakeContext {
    links: Vec<Map<String, Value>>,
    endings: Vec<Value>,
}

impl WakeContext {
    fn read(transaction: &Transaction<'_>, thread: &Thread) -> rusqlite::Result<Option<Self>> {
        let Ok(links) = links_of(thread) else {
            return Ok(None);
        };
        let payloads: Vec<String> = transaction
            .prepare_cached(
                "SELECT payload_json FROM orchestration_v2_projection_messages \
                 WHERE thread_id = ?1 AND instr(payload_json, '\"watchEnded\":true') > 0",
            )?
            .query_map([thread.id()], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let endings = payloads
            .iter()
            .filter_map(|payload| serde_json::from_str::<Value>(payload).ok())
            .flat_map(|message| stamps_of(message.get("notification")))
            .filter(|stamp| stamp["watchEnded"] == true)
            .collect();
        Ok(Some(Self { links, endings }))
    }

    /// `isStalePullRequestWatchStamp`.
    fn stale(&self, stamp: &Value) -> bool {
        let key = Key::of(stamp);
        let Some(link) = self.links.iter().find(|l| visible(l) && key_of(l) == key) else {
            return true;
        };
        let started = &stamp["watchStartedAt"];
        let watch = link.get("watch");
        if stamp["watchEnded"] == true {
            // The final notice outlives its watch, but a replacement watch supersedes it.
            let latest = watch.or(link.get("endedWatch"));
            return latest.and_then(|w| w.get("startedAt")) != Some(started);
        }
        let Some(watch) = watch else {
            // A watch the server ended with a final notice still owes the wakes queued before it.
            let ended_with_notice = self
                .endings
                .iter()
                .any(|ending| &ending["watchStartedAt"] == started && Key::of(ending) == key);
            return !ended_with_notice
                || link.get("endedWatch").and_then(|w| w.get("startedAt")) != Some(started)
                || snapshot_ends_watch(link.get("snapshot"), started.as_str().unwrap_or_default());
        };
        watch.get("startedAt") != Some(started)
            || (!stamp["headSha"].is_null() && watch.get("headSha") != Some(&stamp["headSha"]))
            || snapshot_ends_watch(
                link.get("snapshot"),
                watch["startedAt"].as_str().unwrap_or_default(),
            )
    }
}

/// `isStalePullRequestWatchWake`: a queued wake every pull request of which moved on, which the
/// queue cancels instead of starting.
pub fn stale_wake(
    transaction: &Transaction<'_>,
    thread: &Thread,
    message: &Map<String, Value>,
) -> rusqlite::Result<bool> {
    let stamps = stamps_of(message.get("notification"));
    if stamps.is_empty() {
        return Ok(false);
    }
    let Some(context) = WakeContext::read(transaction, thread)? else {
        return Ok(false);
    };
    Ok(stamps.iter().all(|stamp| context.stale(stamp)))
}

/// `currentPullRequestWatchWake`: a queued wake about several pull requests, rebuilt from the
/// ones still current; `None` when it needs no change.
pub fn current_wake(
    transaction: &Transaction<'_>,
    thread: &Thread,
    message: &Map<String, Value>,
) -> rusqlite::Result<Option<Map<String, Value>>> {
    let stamps = stamps_of(message.get("notification"));
    if stamps.len() < 2 {
        return Ok(None);
    }
    let Some(context) = WakeContext::read(transaction, thread)? else {
        return Ok(None);
    };
    let current: Vec<Value> = stamps
        .iter()
        .filter(|stamp| !context.stale(stamp))
        .cloned()
        .collect();
    if current.is_empty() || current.len() == stamps.len() {
        return Ok(None);
    }
    let sections: Vec<&Value> = current.iter().filter_map(|s| s.get("section")).collect();
    if sections.len() != current.len() {
        return Ok(None);
    }
    let wakes: Vec<tern_server_vcs::pull_requests::watch::Wake> = sections
        .iter()
        .map(|section| tern_server_vcs::pull_requests::watch::Wake {
            text: section["text"].as_str().unwrap_or_default().to_owned(),
            notification: json!({
                "source": { "kind": "monitor" },
                "outcome": section["outcome"],
                "summary": section["summary"],
            }),
        })
        .collect();
    let wake = tern_server_vcs::pull_requests::watch::combine(&wakes);
    let mut source = Map::new();
    source.insert("kind".into(), json!("monitor"));
    if current.len() == 1 {
        let mut first = current[0].clone();
        if let Value::Object(stamp) = &mut first {
            stamp.shift_remove("section");
        }
        source.insert("pullRequest".into(), first);
    } else {
        source.insert("pullRequest".into(), current[0].clone());
        source.insert("otherPullRequests".into(), json!(current[1..]));
    }
    let mut notification = Map::new();
    notification.insert("source".into(), Value::Object(source));
    notification.insert("outcome".into(), wake.notification["outcome"].clone());
    notification.insert("summary".into(), wake.notification["summary"].clone());
    let mut rebuilt = message.clone();
    rebuilt.insert("text".into(), json!(wake.text));
    rebuilt.insert("notification".into(), Value::Object(notification));
    Ok(Some(rebuilt))
}

/// A queued monitor wake from the server, which the queue starts as upstream does
/// (`followsCurrentConversation`: it runs on the thread's current model).
pub fn is_monitor_wake(message: &Map<String, Value>) -> bool {
    message
        .get("notification")
        .is_some_and(|n| n["source"]["kind"] == "monitor")
        && message.get("createdBy").and_then(Value::as_str) == Some("agent")
        && message.get("creationSource").and_then(Value::as_str) != Some("provider")
        && message
            .get("delegatedCompletion")
            .is_none_or(Value::is_null)
}
