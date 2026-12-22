//! The native commands behind `create_threads`. An entry shares its caller's checkout.
//! The thread, its optional first message and the caller's timeline record commit together.
//! What each step decides is `tern-server-threads-model`'s `threads::batch_creation`; this module
//! reads the caller, the receipts and the project, and commits.

use std::sync::Arc;

use jiff::Timestamp;
use rusqlite::Transaction;
use serde_json::Value;
use tern_server_threads_model::threads::batch_creation::{
    self as model, answer, caller_limit, check_modes, check_project, check_provider, create,
    creation_record, id_in_use, own_receipt, owning_run, resolved_from,
};
use tern_server_threads_model::threads::metadata::UpdateError;

use super::decide::{Plan, Refusal};
use super::thread::{self, Thread, iso};
use super::{Threads, Undefined, commit, control, delegation, launch, read_receipt};
use crate::turns::{ids, intake, rollback};

pub use model::{BatchEntry, BatchSelection};

#[derive(Debug)]
pub struct BatchError {
    pub code: &'static str,
    pub message: String,
}

impl BatchError {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        UpdateError::new(code, message).into()
    }

    fn dispatch(refusal: Refusal) -> Self {
        model::refused(refusal).into()
    }
}

impl From<UpdateError> for BatchError {
    fn from(UpdateError { code, message }: UpdateError) -> Self {
        Self { code, message }
    }
}

impl From<rusqlite::Error> for BatchError {
    fn from(error: rusqlite::Error) -> Self {
        tracing::warn!(%error, "batch thread creation transaction failed");
        Self::new(
            "orchestration_error",
            "The thread creation could not be saved.",
        )
    }
}

fn first_message(
    entry: &BatchEntry,
    parent_id: &str,
) -> Result<Option<intake::Message>, BatchError> {
    entry
        .message_input(parent_id)
        .map(|input| {
            intake::decode_message(&input)
                .map_err(|_| BatchError::new("invalid_request", "The initial message is invalid."))
        })
        .transpose()
}

fn read_thread(transaction: &Transaction<'_>, id: &str) -> Result<Thread, BatchError> {
    thread::read(transaction, id)?
        .and_then(Result::ok)
        .filter(|thread| !thread.deleted())
        .ok_or_else(|| BatchError::new("thread_not_found", "The thread was not found."))
}

impl Threads {
    pub async fn create_batch_entry(
        self: &Arc<Self>,
        entry: BatchEntry,
    ) -> Result<Value, BatchError> {
        let thread_id = entry.thread_id();
        let threads = self.clone();
        let result = tokio::task::spawn_blocking(move || {
            threads
                .db
                .write(|transaction| threads.commit_batch_entry(transaction, &entry))
        })
        .await
        .map_err(|_| {
            BatchError::new(
                "orchestration_error",
                "The thread creation ended unexpectedly.",
            )
        })??;
        self.run_effects_later(&thread_id);
        Ok(result)
    }

    fn commit_batch_entry(
        &self,
        transaction: &Transaction<'_>,
        entry: &BatchEntry,
    ) -> Result<Value, BatchError> {
        let parent_id = entry.caller["id"].as_str().unwrap_or_default();
        let parent = read_thread(transaction, parent_id)?;
        let runs = control::runs(transaction, parent_id)?;
        let run = owning_run(&parent, &runs, entry)?;
        let project = parent.text("projectId").unwrap_or_default();
        let limit = caller_limit(&parent);
        let id = entry.thread_id();
        let create_id = entry.command("create-thread");
        let now = Timestamp::now().as_millisecond();
        let message = first_message(entry, parent_id)?;
        let settings = self.turns.settings();
        let provider = |instance: &str| {
            let enabled = delegation::instance_enabled(&settings, project, instance);
            check_provider(enabled, project, instance)
        };
        let mut undefined = Undefined::new();
        if let Some(receipt) = read_receipt(transaction, &create_id)? {
            own_receipt(
                &receipt.status,
                &receipt.command_type,
                &receipt.thread_id,
                &id,
            )?;
            if let Some(mut message) = message {
                let dispatch_id = entry.command("dispatch-thread");
                if launch::command_run(transaction, &create_id)?.is_none()
                    && read_receipt(transaction, &dispatch_id)?.is_none()
                {
                    let target = read_thread(transaction, &id)?;
                    check_modes(
                        &limit,
                        target.text("runtimeMode").unwrap_or_default(),
                        target.text("interactionMode").unwrap_or_default(),
                    )?;
                    provider(target.provider_instance_id().unwrap_or_default())?;
                    message.limit = Some(limit);
                    let plan = intake::message(
                        transaction,
                        &id,
                        &dispatch_id,
                        &message,
                        self.turns.as_ref(),
                        now,
                    )?
                    .map_err(BatchError::dispatch)?;
                    undefined.extend(commit_batch_plan(
                        transaction,
                        &dispatch_id,
                        &id,
                        "message.dispatch",
                        &plan,
                    )?);
                }
            }
        } else {
            let selection = resolved_from(&parent, entry)?;
            check_project(launch::project_root(transaction, project)?.is_some())?;
            check_modes(&limit, &selection.runtime_mode, &selection.interaction_mode)?;
            provider(selection.model["instanceId"].as_str().unwrap_or_default())?;
            let create = create(entry, selection, &parent);
            let plan = intake::create_with_message(
                transaction,
                &id,
                &create_id,
                &create,
                message.as_ref(),
                self.turns.as_ref(),
                now,
            )?
            .map_err(BatchError::dispatch)?;
            undefined.extend(commit_batch_plan(
                transaction,
                &create_id,
                &id,
                "thread.create",
                &plan,
            )?);
            let target = read_thread(transaction, &id)?;
            let target_runs = control::runs(transaction, &id)?;
            let record_id = entry.command("record-created-thread");
            let provider_turn = rollback::provider_turn_for_run(transaction, parent_id, run)?;
            let event = creation_record(
                &ids::created_thread_item(&record_id),
                run,
                provider_turn.as_ref(),
                parent_id,
                &target,
                target_runs.last(),
                &iso(now),
            );
            let record = Plan {
                events: vec![event],
                ..Plan::default()
            };
            undefined.extend(commit_batch_plan(
                transaction,
                &record_id,
                parent_id,
                "thread.created.record",
                &record,
            )?);
        }
        let thread = read_thread(transaction, &id)?;
        let runs = control::runs(transaction, &id)?;
        for (sequence, keys) in undefined {
            self.db.note_undefined(sequence, keys);
        }
        Ok(answer(&id, &thread, runs.last()))
    }
}

fn commit_batch_plan(
    transaction: &Transaction<'_>,
    command_id: &str,
    thread_id: &str,
    kind: &str,
    plan: &Plan,
) -> Result<Undefined, BatchError> {
    let committed = commit(transaction, command_id, thread_id, kind, plan)?;
    if committed.replayed {
        return Err(id_in_use().into());
    }
    Ok(committed.undefined)
}
