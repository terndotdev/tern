//! Native MCP cancellation. Only this path groups the stops, queued turns and delivery
//! resolution. A refused descendant must leave its parent's delivery intact.
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use jiff::Timestamp;
use rusqlite::Transaction;
use tern_server_mcp::ThreadCaller;
use tern_server_wire::uri::encode_uri_component;

use super::commands::{self, Resolution};
use super::completion::{self, Store};
use crate::threads::command::{Command, Kind};
use crate::threads::metadata::mode_code;
use crate::threads::thread::{self, iso};
use crate::threads::{Outcome, Threads, control, launch, read_receipt, records};
use crate::turns::Session;
use crate::turns::intake::Limit;
use crate::unwind::unfinished;
use tern_server_threads_model::threads::delegation::cancel::{
    OwnerReads, Unstoppable, cancel_stops, cancelled_task, modes, owns, queued_cancels, replays,
    stop_command_id,
};
use tern_server_threads_model::threads::dispatch::QueueStart;

/// The same command id for each retry of an MCP operation within a credential.
pub fn stable_command_id(namespace: &str, operation: &str, key: &str) -> String {
    format!(
        "command:mcp:{}:{}:{}",
        encode_uri_component(namespace),
        encode_uri_component(operation),
        encode_uri_component(key)
    )
}

#[derive(Clone)]
pub struct Cancellation {
    pub caller: ThreadCaller,
    pub limit: Limit,
    pub task_id: String,
    pub child_id: String,
    pub child_run_id: String,
    pub reason: String,
    pub key: String,
}

#[derive(Debug)]
pub struct DelegationFailure {
    pub code: &'static str,
    pub message: String,
}

impl DelegationFailure {
    pub(super) fn denied() -> Self {
        Self {
            code: "capability_denied",
            message: "The calling session no longer owns this thread.".into(),
        }
    }

    pub(super) fn limit(owner: &thread::Thread) -> Result<Limit, Self> {
        modes(owner).ok_or_else(DelegationFailure::denied)
    }

    fn refused(message: impl Into<String>) -> Self {
        Self {
            code: "task_not_cancellable",
            message: message.into(),
        }
    }
}

impl From<rusqlite::Error> for DelegationFailure {
    fn from(_: rusqlite::Error) -> Self {
        Self {
            code: "orchestration_error",
            message: "Unable to commit the delegated task command.".into(),
        }
    }
}

/// What checking a caller's ownership reads, in the writer's transaction.
struct Owner<'a, 'b>(&'a Transaction<'b>);

impl OwnerReads for Owner<'_, '_> {
    type Error = rusqlite::Error;

    fn bound_sessions(
        &mut self,
        thread_id: &str,
    ) -> rusqlite::Result<Vec<tern_server_threads_model::threads::work::BoundSession>> {
        records::bound_sessions(self.0, thread_id)
    }

    fn provider_thread(&mut self, id: &str) -> rusqlite::Result<Option<completion::Record>> {
        control::provider_thread(self.0, id)
    }
}

impl Threads {
    /// Pin the live provider session before taking the database writer. Check both the
    /// stored binding and the credential, which can be revoked independently of the DB.
    pub(super) fn as_delegator<T>(
        &self,
        caller: &ThreadCaller,
        apply: impl FnOnce(
            &Transaction<'_>,
            &thread::Thread,
            &HashSet<String>,
        ) -> Result<T, DelegationFailure>,
    ) -> Result<T, DelegationFailure> {
        self.turns
            .with_delegation_session(caller, |session, live| {
                self.db.write(|tx| {
                    self.check_session(caller, session)?;
                    let owner = Self::owner(caller, tx, session)?;
                    let result = apply(tx, &owner, live)?;
                    self.check_session(caller, session)?;
                    Ok(result)
                })
            })
            .ok_or_else(DelegationFailure::denied)?
    }

    fn check_session(
        &self,
        caller: &ThreadCaller,
        session: &Session,
    ) -> Result<(), DelegationFailure> {
        let mcp = &self.turns.mcp;
        if session.gone.load(Ordering::SeqCst)
            || session.lost.load(Ordering::SeqCst)
            || !mcp.is_live(caller)
            || mcp
                .session(&caller.thread_id)
                .is_none_or(|prepared| prepared.credential_id != caller.credential_id)
        {
            return Err(DelegationFailure::denied());
        }
        Ok(())
    }

    fn owner(
        caller: &ThreadCaller,
        tx: &Transaction<'_>,
        session: &Session,
    ) -> Result<thread::Thread, DelegationFailure> {
        let parent = &caller.thread_id;
        let Some(Ok(owner)) = thread::read(tx, parent)? else {
            return Err(DelegationFailure::denied());
        };
        if !owns(
            &mut Owner(tx),
            parent,
            &owner,
            &session.id,
            &session.instance_id,
        )? {
            return Err(DelegationFailure::denied());
        }
        Ok(owner)
    }

    /// Read the caller and every local delegate in one snapshot, including finished tasks
    /// whose threads may be running other work. UNION visits a shared child only once.
    pub async fn cancellation_modes(
        self: &Arc<Self>,
        parent_id: &str,
        child_id: &str,
    ) -> Result<(Limit, Vec<Limit>), String> {
        let db = self.db.clone();
        let parent = parent_id.to_owned();
        let child = child_id.to_owned();
        tokio::task::spawn_blocking(move || {
            db.read(|tx| {
                let mut query = tx.prepare_cached(
                    "WITH RECURSIVE tree(id) AS (
                        SELECT ?1 UNION
                        SELECT task.child_thread_id FROM orchestration_v2_projection_subagents AS task
                        JOIN tree ON task.thread_id = tree.id
                        WHERE task.origin = 'app_owned' AND task.child_thread_id IS NOT NULL
                    )
                    SELECT thread_id = ?2, json_extract(payload_json, '$.runtimeMode'),
                           json_extract(payload_json, '$.interactionMode')
                    FROM orchestration_v2_projection_threads
                    WHERE thread_id IN (SELECT id FROM tree UNION SELECT ?2) AND deleted_at IS NULL",
                )?;
                let mut caller = None;
                let mut targets = Vec::new();
                let mut rows = query.query([child, parent])?;
                while let Some(row) = rows.next()? {
                    let modes = Limit {
                        runtime_mode: row.get(1)?,
                        interaction_mode: row.get(2)?,
                    };
                    if row.get::<_, bool>(0)? {
                        caller = Some(modes);
                    } else {
                        targets.push(modes);
                    }
                }
                let caller = caller.ok_or(rusqlite::Error::QueryReturnedNoRows)?;
                Ok::<_, rusqlite::Error>((caller, targets))
            })
        })
        .await
        .map_err(unfinished)?
        .map_err(|_| "Unable to read the modes of the calling thread and its delegates.".to_owned())
    }

    pub async fn cancel_delegated_task(
        self: &Arc<Self>,
        request: Cancellation,
    ) -> Result<(), DelegationFailure> {
        let this = self.clone();
        let child = request.child_id.clone();
        let parent = request.caller.thread_id.clone();
        let (stops, offer) = tokio::task::spawn_blocking(move || {
            this.as_delegator(&request.caller, |tx, owner, live| {
                request.write(&this, tx, owner, live)
            })
        })
        .await
        .map_err(|_| DelegationFailure::refused("The cancellation worker stopped."))??;
        // Only committed commands may start queues, interrupt providers or offer wakes.
        for id in stops {
            self.start_queued(&id, QueueStart::Next(None)).await;
            self.run_effects_later(&id);
        }
        self.run_effects_later(&parent);
        if offer {
            self.offer_deliveries(&parent).await;
        }
        if let Err(error) = self.sync_delegated_child(&child).await {
            tracing::warn!(%error, %child, "a delegated task could not be finalized");
        }
        Ok(())
    }
}

impl Cancellation {
    fn id(&self, operation: &str) -> String {
        stable_command_id(&self.caller.credential_id, operation, &self.key)
    }

    /// Rebuild the tree under the writer lock. A new delegate must pass the same checks as
    /// the original targets. Reverse traversal puts each descendant before its parent.
    fn stops(
        &self,
        tx: &Transaction<'_>,
        owner: &thread::Thread,
    ) -> Result<Vec<String>, DelegationFailure> {
        let current = DelegationFailure::limit(owner)?;
        cancel_stops(
            &mut Store(tx),
            &self.caller.thread_id,
            &self.child_id,
            [&self.limit, &current],
        )?
        .map_err(|unstoppable| match unstoppable {
            Unstoppable::Changed => DelegationFailure::refused("The delegation tree changed."),
            Unstoppable::Unavailable => {
                DelegationFailure::refused("A delegated thread is unavailable.")
            }
            Unstoppable::Denied => DelegationFailure::denied(),
            Unstoppable::Escalated {
                thread_id: id,
                mode,
                runtime,
                interaction,
            } => DelegationFailure {
                code: mode_code(mode),
                message: format!(
                    "Thread {id} now runs in {runtime}/{interaction} mode, above what this caller may change."
                ),
            },
        })
    }

    fn write(
        &self,
        threads: &Threads,
        tx: &Transaction<'_>,
        owner: &thread::Thread,
        live: &HashSet<String>,
    ) -> Result<(Vec<String>, bool), DelegationFailure> {
        let parent = &self.caller.thread_id;
        let task = cancelled_task(
            completion::tasks_of(tx, parent)?,
            &self.task_id,
            &self.child_id,
        )
        .ok_or_else(|| {
            DelegationFailure::refused("The task is no longer delegated by this thread.")
        })?;
        let stops = self.stops(tx, owner)?;
        let id = self.id("cancel-task");
        if let Some(receipt) = read_receipt(tx, &id)? {
            if replays(
                &receipt.thread_id,
                &receipt.status,
                &receipt.command_type,
                &self.child_id,
            ) {
                return Ok((Vec::new(), false));
            }
            return Err(DelegationFailure::refused(
                "This cancellation request id was already used.",
            ));
        }
        let apply = |command: Command| -> Result<(), DelegationFailure> {
            match threads.run_in_transaction(tx, &command, live, Some(&self.limit))? {
                Outcome::Accepted(_) => Ok(()),
                Outcome::Failed(cause) => Err(DelegationFailure::refused(cause.message)),
                Outcome::NotApplied(what) => Err(DelegationFailure::refused(format!(
                    "This server does not support {what}."
                ))),
                Outcome::InterruptUnchanged { .. } => {
                    unreachable!("only stop and queue cancellation")
                }
            }
        };
        for target in &stops {
            let direct = target == &self.child_id;
            apply(Command {
                command_id: stop_command_id(&id, target, &self.child_id),
                thread_id: target.clone(),
                kind: Kind::Stop {
                    reason: Some(self.reason.clone()),
                    stop_delegated: false,
                    cancels: direct.then(|| (parent.clone(), self.task_id.clone())),
                },
            })?;
        }
        // Stop holds queued turns for Resume. Cancel removes just this task's queued turns.
        let child = completion::read_child(tx, &self.child_id)?
            .ok_or_else(|| DelegationFailure::refused("The delegated thread is unavailable."))?
            .for_task(&self.task_id);
        for run_id in queued_cancels(&child, parent, &self.child_run_id) {
            apply(Command {
                command_id: self.id(&format!("cancel-task-queued-run:{run_id}")),
                thread_id: self.child_id.clone(),
                kind: Kind::QueuedRunCancel { run_id },
            })?;
        }
        let mut offer = false;
        if completion::delivery_state(&task) != Some("disposed") {
            let resolution = Resolution::Dispose;
            let decided = commands::resolve(
                tx,
                parent,
                &self.task_id,
                &resolution,
                &iso(Timestamp::now().as_millisecond()),
            )?;
            offer = decided.as_ref().is_ok_and(|result| result.offer);
            launch::commit_internal(
                tx,
                &self.id("cancel-task-completion-delivery"),
                parent,
                resolution.command_type(),
                decided.map(|result| result.plan),
            )?
            .map_err(DelegationFailure::refused)?;
        }
        Ok((stops, offer))
    }
}
