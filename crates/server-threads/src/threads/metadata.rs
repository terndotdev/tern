//! An MCP title change and the metadata stored by its command, and the check every agent write to
//! a thread makes in its transaction (`authorize`), whose rules are `tern-server-threads-model`'s
//! `threads::metadata`.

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
use tern_server_threads_model::threads::metadata as model;

use super::{Command, Kind, Outcome, Threads, thread};
use crate::turns::intake::Limit;

pub use model::{UpdateError, mode_code};

pub enum TitleUpdate {
    Rename(String),
    Regenerate,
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
    let caller = match caller {
        None => None,
        Some(caller) => {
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
            let shell = shells
                .threads
                .into_iter()
                .chain(shells.archived_threads)
                .next();
            match model::caller(shell.as_ref(), |shell| caller.owns_shell(shell)) {
                Ok(caller) => Some(caller),
                Err(error) => return Ok(Err(error)),
            }
        }
    };
    let target = thread::read(transaction, thread_id)?;
    Ok(model::may_change(thread_id, target, limit, caller.as_ref()))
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
