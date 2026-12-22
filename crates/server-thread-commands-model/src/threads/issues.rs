//! What GitHub issue writes and a thread's issue links decide, from what `tern-server-threads`'
//! `threads::issues` reads in the change's transaction: whether the calling thread or MCP client
//! may write issues (`thread_may_write`, `client_may_write`), whether it may still change the
//! thread's links (`thread_may_link`, `client_may_link`), whether the project and its workspace
//! are the ones the issue was resolved in (`project_available`, `resolved_in`), and the links a
//! link or unlink leaves with the answer it gives (`change`, `synced`).
//!
//! Whether a credential is live, the client's session and the project rows are read there.

use serde_json::{Value, json};
use tern_server_projection_model::thread::{Thread, Unreadable};
use tern_server_wire::schema::js_trim;

use super::decide::thread_event;
use super::metadata::UpdateError;
use super::plan::{Plan, Refusal};
use crate::turns::intake::Limit;

fn default_mode_required() -> UpdateError {
    UpdateError::new(
        "interaction_mode_escalation_denied",
        "GitHub issue writes require Default mode.",
    )
}

/// The refusal of an issue write whose calling thread's credential ended.
pub fn credential_ended() -> UpdateError {
    UpdateError::new(
        "capability_denied",
        "The calling thread credential is no longer active.",
    )
}

/// Whether the calling thread, as stored, may write issues: in Default mode, still in the
/// project its credential was given for, and started by no linked environment.
pub fn thread_may_write(
    caller: Option<Result<Thread, Unreadable>>,
    thread_project_id: Option<&str>,
) -> Result<(), UpdateError> {
    let Some(Ok(caller)) = caller else {
        return Err(UpdateError::new(
            "thread_not_found",
            "The calling thread was not found.",
        ));
    };
    if caller.text("interactionMode") != Some("default") {
        return Err(default_mode_required());
    }
    if caller.text("projectId") != thread_project_id || caller.has("linkOrigin") {
        return Err(UpdateError::new(
            "capability_denied",
            "This thread no longer has access to change GitHub issues.",
        ));
    }
    Ok(())
}

/// Whether an MCP client may write issues: its session has the source-control scope now
/// (`granted`), and its request is in Default mode.
pub fn client_may_write(granted: bool, limit: &Limit) -> Result<(), UpdateError> {
    if !granted {
        return Err(UpdateError::new(
            "capability_denied",
            "This MCP client needs current source-control write access.",
        ));
    }
    if limit.interaction_mode != "default" {
        return Err(default_mode_required());
    }
    Ok(())
}

/// Whether the project of an issue write is `present`, in the workspace it was resolved in.
pub fn project_available(present: bool) -> Result<(), UpdateError> {
    if present {
        return Ok(());
    }
    Err(UpdateError::new(
        "capability_denied",
        "The project is unavailable or its workspace changed.",
    ))
}

/// Whether the calling thread may change the links of `thread_id`: only its own, while its
/// credential is `live`, which is asked only for its own.
pub fn thread_may_link(
    caller_id: &str,
    thread_id: &str,
    live: impl FnOnce() -> bool,
) -> Result<(), UpdateError> {
    if caller_id != thread_id || !live() {
        return Err(UpdateError::new(
            "capability_denied",
            "The calling thread credential can no longer change these issue links.",
        ));
    }
    Ok(())
}

/// Whether an MCP client may change a thread's links: its session may operate now (`granted`).
pub fn client_may_link(granted: bool) -> Result<(), UpdateError> {
    if granted {
        return Ok(());
    }
    Err(UpdateError::new(
        "capability_denied",
        "This MCP client no longer has write access.",
    ))
}

/// Whether the thread is still in the project the issue was resolved for, and the issue's
/// project still has its workspace (`bound`).
pub fn resolved_in(
    thread: &Thread,
    thread_project_id: &str,
    bound: bool,
) -> Result<(), UpdateError> {
    if thread.text("projectId") != Some(thread_project_id) || !bound {
        return Err(UpdateError::new(
            "capability_denied",
            "The project or its workspace changed while resolving the issue.",
        ));
    }
    Ok(())
}

/// Whether two links name one issue: the tracker and key as written, the host and scope in any
/// case, all but the tracker trimmed.
fn same_issue(left: &Value, right: &Value) -> bool {
    left["tracker"] == right["tracker"]
        && ["host", "scope"].into_iter().all(|key| {
            left[key]
                .as_str()
                .zip(right[key].as_str())
                .is_some_and(|(a, b)| js_trim(a).eq_ignore_ascii_case(js_trim(b)))
        })
        && left["key"].as_str().map(js_trim) == right["key"].as_str().map(js_trim)
}

/// The issue a link is made of, as GitHub answered for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    pub url: String,
    pub title: String,
}

/// What a link or unlink does.
#[derive(Debug, Clone, PartialEq)]
pub struct Change {
    /// What the tool answers once the links are saved.
    pub result: Value,
    /// The command to record and the thread's links after it; `None` when the thread's links
    /// already are as asked, and nothing is written.
    pub links: Option<(&'static str, Vec<Value>)>,
}

/// Links the issue `identity` names to the thread with its `snapshot`, or unlinks it with none.
/// `requested_url` is the URL the agent named it by.
pub fn change(
    thread: &Thread,
    identity: Value,
    requested_url: Option<String>,
    snapshot: Option<Snapshot>,
    now: &str,
) -> Result<Change, UpdateError> {
    let links = match thread.get("issues") {
        Some(Value::Array(links)) => links.as_slice(),
        None => &[],
        Some(_) => {
            return Err(UpdateError::new(
                "orchestration_error",
                "The stored issue links are invalid.",
            ));
        }
    };
    let mut result = identity.clone();
    let existing = links.iter().position(|link| same_issue(link, &identity));
    let links = if let Some(snapshot) = snapshot {
        let url = requested_url.unwrap_or(snapshot.url);
        result["url"] = json!(url);
        result["alreadyLinked"] = json!(existing.is_some());
        if existing.is_some() {
            return Ok(Change {
                result,
                links: None,
            });
        }
        let mut link = identity;
        link["url"] = json!(url);
        link["source"] = json!("agent");
        link["linkedAt"] = json!(now);
        link["displayKey"] = json!(format!("#{}", result["key"].as_str().unwrap_or_default()));
        link["title"] = json!(snapshot.title);
        let mut links = links.to_vec();
        links.push(link);
        ("thread.issue.link", links)
    } else {
        result["wasLinked"] = json!(existing.is_some());
        let Some(index) = existing else {
            if let Some(url) = requested_url {
                result["url"] = json!(url);
            }
            return Ok(Change {
                result,
                links: None,
            });
        };
        let mut links = links.to_vec();
        result["url"] = links.remove(index)["url"].clone();
        ("thread.issue.unlink", links)
    };
    Ok(Change {
        result,
        links: Some(links),
    })
}

/// The thread with its issue links `links`, as the event that records them.
pub fn synced(mut thread: Thread, links: Vec<Value>, now: &str) -> Result<Plan, Refusal> {
    thread.set("issues", Value::Array(links));
    thread.set("updatedAt", json!(now));
    thread_event("thread.issue-synced", &thread, now).map(|event| Plan {
        events: vec![event],
        ..Plan::default()
    })
}
