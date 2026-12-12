//! An MCP title change and the metadata stored by its command.

use std::collections::HashSet;
use std::sync::Arc;

use rusqlite::{OptionalExtension, Transaction, params};
use serde_json::{Value, json};
use tern_server_mcp::ThreadCaller;
use tern_server_projection::shell::{
    self,
    rows::{Filter, Location},
};
use tern_server_store::Snapshot;

use super::{Command, Kind, Outcome, Threads, thread};
use crate::turns::intake::Limit;

pub enum TitleUpdate {
    Rename(String),
    Regenerate,
}

#[derive(Debug)]
pub struct UpdateError {
    pub code: &'static str,
    pub message: String,
}

impl UpdateError {
    pub(super) fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

pub fn mode_code(mode: &str) -> &'static str {
    if mode == "interaction" {
        "interaction_mode_escalation_denied"
    } else {
        "runtime_mode_escalation_denied"
    }
}

impl Threads {
    pub async fn update_title(
        self: &Arc<Self>,
        thread_id: &str,
        command_id: String,
        update: TitleUpdate,
        limit: Limit,
        caller: Option<ThreadCaller>,
    ) -> Result<Value, UpdateError> {
        let action = match &update {
            TitleUpdate::Rename(_) => "rename",
            TitleUpdate::Regenerate => "regenerate_title",
        };
        let (title, regenerate_title) = match update {
            TitleUpdate::Rename(title) => (Some(title), None),
            TitleUpdate::Regenerate => (None, Some(true)),
        };
        let command = Command {
            command_id,
            thread_id: thread_id.to_owned(),
            kind: Kind::MetadataUpdate {
                title,
                regenerate_title,
                limit_recovery: None,
            },
        };
        let this = self.clone();
        let result = tokio::task::spawn_blocking(move || -> rusqlite::Result<_> {
            if let Err(outcome) = this.ensure_command_transcripts(&command) {
                return Ok(Err(dispatch_failure(outcome)));
            }
            this.db.write(|transaction| {
                if let Err(error) =
                    authorize(transaction, &command.thread_id, &limit, caller.as_ref())?
                {
                    return Ok(Err(error));
                }
                let outcome =
                    this.run_in_transaction(transaction, &command, &HashSet::new(), None)?;
                let Outcome::Accepted(sequence) = outcome else {
                    return Ok(Err(dispatch_failure(outcome)));
                };
                let metadata = recorded_metadata(transaction, &command)?;
                Ok(Ok(json!({
                    "threadId": command.thread_id,
                    "action": action,
                    "commandId": command.command_id,
                    "sequence": sequence,
                    "title": metadata["title"],
                    "titleRegeneration": metadata["titleRegeneration"],
                    "linkedPullRequest": metadata["linkedPullRequest"],
                    "updatedAt": metadata["updatedAt"],
                })))
            })
        })
        .await;
        match result {
            Ok(Ok(Ok(result))) => {
                self.run_effects_later(thread_id);
                Ok(result)
            }
            Ok(Ok(Err(error))) => Err(error),
            other => {
                tracing::warn!(thread_id, error = ?other, "an MCP title update failed");
                Err(UpdateError::new(
                    "orchestration_error",
                    format!("Unable to update the title of thread {thread_id}."),
                ))
            }
        }
    }
}

fn dispatch_failure(outcome: Outcome) -> UpdateError {
    let message = match outcome {
        Outcome::Failed(cause) => cause.message,
        Outcome::NotApplied(what) => format!("This server does not support {what}."),
        _ => unreachable!("title commands complete with a receipt or fail"),
    };
    UpdateError::new("orchestration_error", message)
}

/// Check fresh ownership and modes before applying the command or replaying its receipt.
pub(super) fn authorize(
    transaction: &Transaction<'_>,
    thread_id: &str,
    limit: &Limit,
    caller: Option<&ThreadCaller>,
) -> rusqlite::Result<Result<(), UpdateError>> {
    let mut caller_limit = None;
    let mut link_session = None;
    if let Some(caller) = caller {
        let filter = Filter {
            thread_id: Some(&caller.thread_id),
            location: Location::Any,
            thread_ids: None,
            include_deleted: false,
        };
        let Ok(shells) = shell::threads(&Snapshot::owned(transaction), &filter)? else {
            return Ok(Err(UpdateError::new(
                "orchestration_error",
                "Unable to read the calling thread.",
            )));
        };
        let Some(shell) = shells
            .threads
            .into_iter()
            .chain(shells.archived_threads)
            .next()
        else {
            return Ok(Err(UpdateError::new(
                "thread_not_found",
                "The calling thread was not found.",
            )));
        };
        if !caller.owns_shell(&shell) {
            return Ok(Err(UpdateError::new(
                "parent_not_active",
                "The calling provider no longer owns an active thread run.",
            )));
        }
        caller_limit = Some(Limit {
            runtime_mode: shell["runtimeMode"].as_str().unwrap_or_default().to_owned(),
            interaction_mode: shell["interactionMode"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
        });
        let origin = &shell["linkOrigin"];
        if origin["access"] != "full-access" {
            link_session = origin["sessionId"].as_str().map(str::to_owned);
        }
    }
    let Some(target) = thread::read(transaction, thread_id)? else {
        return Ok(Err(UpdateError::new(
            "thread_not_found",
            format!("Thread {thread_id} was not found."),
        )));
    };
    let Ok(target) = target else {
        return Ok(Err(UpdateError::new(
            "orchestration_error",
            format!("Unable to read thread {thread_id}."),
        )));
    };
    if target.deleted() {
        return Ok(Err(UpdateError::new(
            "thread_not_found",
            format!("Thread {thread_id} was not found."),
        )));
    }
    if let Some(session) = link_session.as_deref()
        && target
            .get("linkOrigin")
            .and_then(|origin| origin["sessionId"].as_str())
            != Some(session)
    {
        return Ok(Err(UpdateError::new(
            "capability_denied",
            "This agent can only change threads started by the same linked environment.",
        )));
    }
    let runtime = target.text("runtimeMode").unwrap_or_default();
    let interaction = target.text("interactionMode").unwrap_or_default();
    for limit in [Some(limit), caller_limit.as_ref()].into_iter().flatten() {
        if let Some(mode) = limit.exceeded(runtime, interaction) {
            return Ok(Err(UpdateError::new(
                mode_code(mode),
                format!(
                    "Thread {thread_id} now runs in {runtime}/{interaction} mode, above what this caller may change."
                ),
            )));
        }
    }
    Ok(Ok(()))
}

fn recorded_metadata(transaction: &Transaction<'_>, command: &Command) -> rusqlite::Result<Value> {
    let payload: Option<String> = transaction
        .prepare_cached(
            "SELECT payload_json FROM orchestration_events
             WHERE command_id = ?1 AND stream_id = ?2 AND event_type = 'thread.metadata-updated'
             ORDER BY sequence LIMIT 1",
        )?
        .query_row(params![command.command_id, command.thread_id], |row| {
            row.get(0)
        })
        .optional()?;
    if let Some(payload) = payload {
        return serde_json::from_str(&payload).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(
                0,
                rusqlite::types::Type::Text,
                Box::new(error),
            )
        });
    }
    // A remembered command can outlive its event after compaction.
    thread::read(transaction, &command.thread_id)?
        .and_then(Result::ok)
        .map(|thread| Value::Object(thread.0))
        .ok_or(rusqlite::Error::QueryReturnedNoRows)
}
