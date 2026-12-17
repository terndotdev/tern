//! What thread commands do to a thread, ported from `Orchestrator.ts` (`dispatchThreadVisit`,
//! the events and effects of `dispatchThreadMutation`, which side chats the `thread.archive` case
//! of `dispatchOnce` takes) and `ThreadDeletion.ts` (`planThreadDeletion`), from the state
//! `tern-server-threads`' `decide` reads in the command's transaction and hands in.
//!
//! A decision returns the events and effects to commit, or why upstream refuses the command, word
//! for word. Where upstream would change state own mode does not hold yet, the command is not
//! applied and nothing is written. Provider sessions a command detaches get a
//! `provider-session.detached` event and a `provider-session.detach` effect. The events a delete
//! adds for the thread's runs and delegated cohorts read the store, so `decide` puts them right
//! after the thread's own event (`SPLICE_AT`).

use serde_json::{Map, Value, json};
use tern_server_projection_model::shell::schemas::{LIMIT_RECOVERY, PULL_REQUEST_LINK, opens};
use tern_server_projection_model::thread::{Thread, Unreadable};
use tern_server_wire::schema::encode;
use tern_server_wire::time::{iso, parse_millis};

use super::opens::record_open;
use super::plan::{Effect, Event, Plan, Refusal};
use super::work::BoundSession;

/// Where the events a command reads from the store go in its plan: after the thread's own event,
/// before the sessions it detaches.
pub const SPLICE_AT: usize = 1;

/// `OrchestrationV2LimitRecoveryUpdate`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LimitRecoveryUpdate {
    pub run_id: String,
    pub reset_at: String,
    pub auto_resume: Option<bool>,
    pub snooze: Option<bool>,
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
