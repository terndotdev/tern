//! Authority for GitHub issue writes and durable changes to a thread's issue links.

use std::sync::Arc;

use futures_util::future::BoxFuture;
use rusqlite::{Transaction, params};
use serde_json::{Value, json};
use tern_server_mcp::ThreadCaller;
use tern_server_vcs::source_control::{IssueLinkMetadata, ProjectIssue};
use tern_server_wire::schema::js_trim;

use super::decide::{Plan, thread_event};
use super::launch::commit_internal;
use super::metadata::{UpdateError, authorize};
use super::{Threads, thread};
use crate::turns::intake::Limit;

#[derive(Clone)]
pub enum IssueCaller {
    Thread(ThreadCaller),
    Client { session_id: String },
}

pub struct IssueChange {
    pub thread_id: String,
    pub thread_project_id: String,
    pub issue: ProjectIssue,
    pub requested_url: Option<String>,
    /// A verified issue snapshot for link, or None for unlink.
    pub metadata: Option<IssueLinkMetadata>,
}

pub struct IssueWriteAccess {
    pub caller: IssueCaller,
    pub limit: Limit,
    pub thread_project_id: Option<String>,
}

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

fn client_can_write(
    tx: &Transaction<'_>,
    session_id: &str,
    now: &str,
    source_control: bool,
) -> rusqlite::Result<bool> {
    tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM auth_sessions AS session
         WHERE session_id = ?1 AND revoked_at IS NULL AND expires_at > ?2
         AND subject = 'mcp-client' AND method = 'bearer-access-token'
         AND EXISTS(SELECT 1 FROM json_each(session.scopes) WHERE value = 'orchestration:operate')
         AND (NOT ?3 OR EXISTS(SELECT 1 FROM json_each(session.scopes) WHERE value = 'source-control:write')))",
        params![session_id, now, source_control],
        |row| row.get(0),
    )
}

fn authorize_write(
    tx: &Transaction<'_>,
    mcp: &tern_server_mcp::Mcp,
    access: &IssueWriteAccess,
    project_id: &str,
    workspace_root: Option<&str>,
) -> rusqlite::Result<Result<(), UpdateError>> {
    match &access.caller {
        IssueCaller::Thread(owner) => {
            if !mcp.is_live(owner) {
                return Ok(Err(UpdateError::new(
                    "capability_denied",
                    "The calling thread credential is no longer active.",
                )));
            }
            if let Err(error) = authorize(tx, &owner.thread_id, &access.limit, Some(owner))? {
                return Ok(Err(error));
            }
            let Some(Ok(caller)) = thread::read(tx, &owner.thread_id)? else {
                return Ok(Err(UpdateError::new(
                    "thread_not_found",
                    "The calling thread was not found.",
                )));
            };
            if caller.text("interactionMode") != Some("default") {
                return Ok(Err(UpdateError::new(
                    "interaction_mode_escalation_denied",
                    "GitHub issue writes require Default mode.",
                )));
            }
            if caller.text("projectId") != access.thread_project_id.as_deref()
                || caller
                    .get("linkOrigin")
                    .is_some_and(|origin| !origin.is_null())
            {
                return Ok(Err(UpdateError::new(
                    "capability_denied",
                    "This thread no longer has access to change GitHub issues.",
                )));
            }
        }
        IssueCaller::Client { session_id } => {
            let now = thread::iso(tern_server_mcp::now_ms());
            if !client_can_write(tx, session_id, &now, true)? {
                return Ok(Err(UpdateError::new(
                    "capability_denied",
                    "This MCP client needs current source-control write access.",
                )));
            }
            if access.limit.interaction_mode != "default" {
                return Ok(Err(UpdateError::new(
                    "interaction_mode_escalation_denied",
                    "GitHub issue writes require Default mode.",
                )));
            }
        }
    }
    if let Err(error) = check_project(tx, project_id, workspace_root)? {
        return Ok(Err(error));
    }
    Ok(Ok(()))
}

fn check_project(
    tx: &Transaction<'_>,
    project_id: &str,
    workspace_root: Option<&str>,
) -> rusqlite::Result<Result<(), UpdateError>> {
    let present = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM projection_projects
         WHERE project_id = ?1 AND deleted_at IS NULL
         AND (?2 IS NULL OR workspace_root = ?2))",
        params![project_id, workspace_root],
        |row| row.get::<_, bool>(0),
    )?;
    Ok(if present {
        Ok(())
    } else {
        Err(UpdateError::new(
            "capability_denied",
            "The project is unavailable or its workspace changed.",
        ))
    })
}

fn change(
    tx: &Transaction<'_>,
    mcp: &tern_server_mcp::Mcp,
    caller: &IssueCaller,
    limit: &Limit,
    request: IssueChange,
) -> rusqlite::Result<Result<Value, UpdateError>> {
    let now = thread::iso(tern_server_mcp::now_ms());
    let owner = match caller {
        IssueCaller::Thread(owner) => {
            if owner.thread_id != request.thread_id || !mcp.is_live(owner) {
                return Ok(Err(UpdateError::new(
                    "capability_denied",
                    "The calling thread credential can no longer change these issue links.",
                )));
            }
            Some(owner)
        }
        IssueCaller::Client { session_id } => {
            if !client_can_write(tx, session_id, &now, false)? {
                return Ok(Err(UpdateError::new(
                    "capability_denied",
                    "This MCP client no longer has write access.",
                )));
            }
            None
        }
    };
    if let Err(error) = authorize(tx, &request.thread_id, limit, owner)? {
        return Ok(Err(error));
    }
    let Some(Ok(mut thread)) = thread::read(tx, &request.thread_id)? else {
        return Ok(Err(UpdateError::new(
            "thread_not_found",
            "The thread was not found.",
        )));
    };
    let bound = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM projection_projects
         WHERE project_id = ?1 AND workspace_root = ?2 AND deleted_at IS NULL)",
        params![request.issue.project_id(), request.issue.workspace_root()],
        |row| row.get::<_, bool>(0),
    )?;
    if thread.text("projectId") != Some(&request.thread_project_id) || !bound {
        return Ok(Err(UpdateError::new(
            "capability_denied",
            "The project or its workspace changed while resolving the issue.",
        )));
    }

    let mut result = request.issue.identity();
    let links = match thread.get("issues") {
        Some(Value::Array(links)) => links.as_slice(),
        None => &[],
        Some(_) => {
            return Ok(Err(UpdateError::new(
                "orchestration_error",
                "The stored issue links are invalid.",
            )));
        }
    };
    let existing = links.iter().position(|link| same_issue(link, &result));
    let (command, links) = if let Some(metadata) = request.metadata {
        let url = request.requested_url.unwrap_or(metadata.url);
        result["url"] = json!(url);
        result["alreadyLinked"] = json!(existing.is_some());
        if existing.is_some() {
            return Ok(Ok(result));
        }
        let mut link = request.issue.identity();
        link["url"] = json!(url);
        link["source"] = json!("agent");
        link["linkedAt"] = json!(now);
        link["displayKey"] = json!(format!("#{}", result["key"].as_str().unwrap_or_default()));
        link["title"] = json!(metadata.title);
        let mut links = links.to_vec();
        links.push(link);
        ("thread.issue.link", links)
    } else {
        result["wasLinked"] = json!(existing.is_some());
        let Some(index) = existing else {
            if let Some(url) = request.requested_url {
                result["url"] = json!(url);
            }
            return Ok(Ok(result));
        };
        let mut links = links.to_vec();
        result["url"] = links.remove(index)["url"].clone();
        ("thread.issue.unlink", links)
    };
    thread.set("issues", json!(links));
    thread.set("updatedAt", json!(now));
    let plan = thread_event("thread.issue-synced", &thread, &now).map(|event| Plan {
        events: vec![event],
        ..Plan::default()
    });
    let command_id = format!("mcp:{}", uuid::Uuid::new_v4());
    Ok(
        commit_internal(tx, &command_id, &request.thread_id, command, plan)?
            .map(|_| result)
            .map_err(|message| UpdateError::new("orchestration_error", message)),
    )
}

impl Threads {
    pub fn authorize_issue_write<'a>(
        self: &'a Arc<Self>,
        access: &'a IssueWriteAccess,
        project_id: &'a str,
        workspace_root: Option<&'a str>,
    ) -> BoxFuture<'a, Result<(), UpdateError>> {
        let db = self.db.clone();
        let mcp = self.turns.mcp.clone();
        let access = IssueWriteAccess {
            caller: access.caller.clone(),
            limit: access.limit.clone(),
            thread_project_id: access.thread_project_id.clone(),
        };
        let project_id = project_id.to_owned();
        let workspace_root = workspace_root.map(str::to_owned);
        Box::pin(async move {
            match tokio::task::spawn_blocking(move || {
                db.read::<_, rusqlite::Error>(|tx| {
                    authorize_write(tx, &mcp, &access, &project_id, workspace_root.as_deref())
                })
            })
            .await
            {
                Ok(Ok(result)) => result,
                _ => Err(UpdateError::new(
                    "orchestration_error",
                    "Unable to check issue write access.",
                )),
            }
        })
    }

    pub fn change_issue(
        self: &Arc<Self>,
        caller: IssueCaller,
        limit: Limit,
        request: IssueChange,
    ) -> BoxFuture<'_, Result<Value, UpdateError>> {
        Box::pin(self.change_issue_inner(caller, limit, request))
    }

    async fn change_issue_inner(
        self: &Arc<Self>,
        caller: IssueCaller,
        limit: Limit,
        request: IssueChange,
    ) -> Result<Value, UpdateError> {
        let db = self.db.clone();
        let mcp = self.turns.mcp.clone();
        match tokio::task::spawn_blocking(move || {
            db.write(|tx| change(tx, &mcp, &caller, &limit, request))
        })
        .await
        {
            Ok(Ok(result)) => result,
            error => {
                tracing::warn!(?error, "an MCP thread issue change failed");
                Err(UpdateError::new(
                    "orchestration_error",
                    "Unable to save the thread's issue links.",
                ))
            }
        }
    }
}
