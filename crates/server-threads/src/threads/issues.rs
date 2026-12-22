//! Authority for GitHub issue writes and durable changes to a thread's issue links. Who may write
//! and what a change does to the links is `tern-server-threads-model`'s `threads::issues`; this
//! module checks the credentials, reads the threads, sessions and projects, and commits.

use std::sync::Arc;

use futures_util::future::BoxFuture;
use rusqlite::{Transaction, params};
use serde_json::Value;
use tern_server_mcp::ThreadCaller;
use tern_server_threads_model::threads::issues::{self as model, Snapshot};
use tern_server_vcs::source_control::{IssueLinkMetadata, ProjectIssue};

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
    let allowed = match &access.caller {
        IssueCaller::Thread(owner) => {
            if !mcp.is_live(owner) {
                return Ok(Err(model::credential_ended()));
            }
            if let Err(error) = authorize(tx, &owner.thread_id, &access.limit, Some(owner))? {
                return Ok(Err(error));
            }
            let caller = thread::read(tx, &owner.thread_id)?;
            model::thread_may_write(caller, access.thread_project_id.as_deref())
        }
        IssueCaller::Client { session_id } => {
            let now = thread::iso(tern_server_mcp::now_ms());
            model::client_may_write(client_can_write(tx, session_id, &now, true)?, &access.limit)
        }
    };
    if let Err(error) = allowed {
        return Ok(Err(error));
    }
    check_project(tx, project_id, workspace_root)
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
    Ok(model::project_available(present))
}

fn change(
    tx: &Transaction<'_>,
    mcp: &tern_server_mcp::Mcp,
    caller: &IssueCaller,
    limit: &Limit,
    request: IssueChange,
) -> rusqlite::Result<Result<Value, UpdateError>> {
    let now = thread::iso(tern_server_mcp::now_ms());
    let (owner, allowed) = match caller {
        IssueCaller::Thread(owner) => (
            Some(owner),
            model::thread_may_link(&owner.thread_id, &request.thread_id, || mcp.is_live(owner)),
        ),
        IssueCaller::Client { session_id } => (
            None,
            model::client_may_link(client_can_write(tx, session_id, &now, false)?),
        ),
    };
    if let Err(error) = allowed {
        return Ok(Err(error));
    }
    if let Err(error) = authorize(tx, &request.thread_id, limit, owner)? {
        return Ok(Err(error));
    }
    let Some(Ok(thread)) = thread::read(tx, &request.thread_id)? else {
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
    if let Err(error) = model::resolved_in(&thread, &request.thread_project_id, bound) {
        return Ok(Err(error));
    }
    let snapshot = request.metadata.map(|metadata| Snapshot {
        url: metadata.url,
        title: metadata.title,
    });
    let changed = model::change(
        &thread,
        request.issue.identity(),
        request.requested_url,
        snapshot,
        &now,
    );
    let (result, command, links) = match changed {
        Ok(model::Change {
            result,
            links: Some((command, links)),
        }) => (result, command, links),
        Ok(unchanged) => return Ok(Ok(unchanged.result)),
        Err(error) => return Ok(Err(error)),
    };
    let plan = model::synced(thread, links, &now);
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
