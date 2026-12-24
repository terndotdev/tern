//! Authorization at the scheduled-task write boundary for the native MCP tools.

use std::sync::Arc;

use rusqlite::Transaction;
use serde_json::Value;
use tern_server_mcp::ThreadCaller;
use tern_server_projection::shell::{
    self,
    rows::{Filter, Location},
};
use tern_server_store::Snapshot;
use tern_server_threads::turns::intake::Limit;

use super::{Ran, ScheduledTasks, Task, TaskError, Upsert, find_task, store};

#[derive(Clone)]
pub struct Access {
    pub caller: Option<ThreadCaller>,
    pub limit: Limit,
}

pub(super) struct SaveGuard {
    pub access: Access,
    pub previous: Option<Task>,
}

/// Why a caller may change nothing here.
pub(crate) enum Barred {
    /// Its thread has no run of its provider under way any more.
    Gone,
    /// An agent of another server started its thread, through a link.
    Linked,
    Unread(TaskError),
}

impl Access {
    fn fresh_limit(&self, transaction: &Transaction<'_>, id: &str) -> Result<Limit, TaskError> {
        self.live_limit(transaction, Some(id))
            .map_err(|barred| match barred {
                Barred::Gone => TaskError::new(
                    "The calling provider no longer owns an active thread run.",
                    Some(id),
                ),
                Barred::Linked => TaskError::new(
                    "A linked caller cannot change this environment's scheduled tasks.",
                    Some(id),
                ),
                Barred::Unread(error) => error,
            })
    }

    /// The modes the caller has now, for the scheduled `task` its call is about if it is about one.
    pub(crate) fn live_limit(
        &self,
        transaction: &Transaction<'_>,
        task: Option<&str>,
    ) -> Result<Limit, Barred> {
        let Some(caller) = &self.caller else {
            return Ok(self.limit.clone());
        };
        let caller_shell = read_shell(transaction, &caller.thread_id, task)
            .map_err(Barred::Unread)?
            .filter(|shell| caller.owns_shell(shell))
            .ok_or(Barred::Gone)?;
        if !caller_shell["linkOrigin"].is_null() {
            return Err(Barred::Linked);
        }
        let runtime = caller_shell["runtimeMode"].as_str().unwrap_or_default();
        let interaction = caller_shell["interactionMode"].as_str().unwrap_or_default();
        // Keep the ceiling from admission if the caller's modes rose while this call waited.
        Ok(Limit {
            runtime_mode: if self.limit.exceeded(runtime, "plan").is_some() {
                self.limit.runtime_mode.clone()
            } else {
                runtime.to_owned()
            },
            interaction_mode: if self
                .limit
                .exceeded("approval-required", interaction)
                .is_some()
            {
                self.limit.interaction_mode.clone()
            } else {
                interaction.to_owned()
            },
        })
    }

    pub(super) fn authorize(
        &self,
        transaction: &Transaction<'_>,
        task: Option<&Task>,
        id: &str,
        run: bool,
    ) -> Result<Limit, TaskError> {
        let limit = self.fresh_limit(transaction, id)?;
        if run && (limit.runtime_mode != "full-access" || limit.interaction_mode != "default") {
            return Err(TaskError::new(
                "Running a scheduled task needs a live full-access/default calling thread or a full-access client.",
                Some(id),
            ));
        }
        if let Some(task) = task {
            check_modes(&limit, &task.runtime_mode, &task.interaction_mode, id)?;
            if let Some(thread) = &task.thread_id {
                check_bound_modes(transaction, &limit, thread, id)?;
            }
        }
        Ok(limit)
    }
}

pub(super) fn check_bound_modes(
    transaction: &Transaction<'_>,
    limit: &Limit,
    thread: &str,
    id: &str,
) -> Result<(), TaskError> {
    if let Some(shell) = read_shell(transaction, thread, Some(id))? {
        check_modes(
            limit,
            shell["runtimeMode"].as_str().unwrap_or_default(),
            shell["interactionMode"].as_str().unwrap_or_default(),
            id,
        )?;
    }
    Ok(())
}

pub(super) fn check_modes(
    limit: &Limit,
    runtime: &str,
    interaction: &str,
    id: &str,
) -> Result<(), TaskError> {
    if let Some(mode) = limit.exceeded(runtime, interaction) {
        return Err(TaskError::new(
            format!("The task or its bound thread exceeds the caller's {mode} mode."),
            Some(id),
        ));
    }
    Ok(())
}

fn read_shell(
    transaction: &Transaction<'_>,
    thread_id: &str,
    task_id: Option<&str>,
) -> Result<Option<Value>, TaskError> {
    let filter = Filter {
        thread_id: Some(thread_id),
        location: Location::Any,
        thread_ids: None,
        include_deleted: false,
    };
    shell::threads(&Snapshot::owned(transaction), &filter)
        .map_err(store("Could not read the thread.", task_id))?
        .map(|shells| {
            shells
                .threads
                .into_iter()
                .chain(shells.archived_threads)
                .next()
        })
        .map_err(|_| TaskError::new("Could not read the thread.", task_id))
}

impl ScheduledTasks {
    pub async fn agent_task(self: &Arc<Self>, id: String) -> Result<Option<Task>, TaskError> {
        let tasks = self.clone();
        tokio::task::spawn_blocking(move || tasks.find(&id))
            .await
            .map_err(|_| TaskError::new("Could not read the scheduled task.", None))?
    }

    pub async fn save_agent_task(
        self: &Arc<Self>,
        input: &Value,
        access: Access,
        previous: Option<Task>,
    ) -> Result<Task, TaskError> {
        let input = Upsert::decode(input)
            .ok_or_else(|| TaskError::new("The scheduled task values are invalid.", None))?;
        let tasks = self.clone();
        let guard = SaveGuard { access, previous };
        tokio::task::spawn_blocking(move || tasks.save(&input, Some(&guard)))
            .await
            .map_err(|_| TaskError::new("Could not save the scheduled task.", None))?
    }

    pub async fn delete_agent_task(
        self: &Arc<Self>,
        id: String,
        access: Access,
    ) -> Result<(), TaskError> {
        let tasks = self.clone();
        tokio::task::spawn_blocking(move || {
            tasks
                .db
                .write(|transaction| {
                    let checked = (|| {
                        let task = find_task(transaction, &id)?
                            .ok_or_else(|| TaskError::new("Schedule task not found.", Some(&id)))?;
                        access.authorize(transaction, Some(&task), &id, false)
                    })();
                    if let Err(error) = checked {
                        return Ok(Err(error));
                    }
                    Self::delete_in(transaction, &id)?;
                    Ok(Ok(()))
                })
                .map_err(store("Could not delete schedule task.", Some(&id)))?
        })
        .await
        .map_err(|_| TaskError::new("Could not delete the scheduled task.", None))?
    }

    pub async fn run_agent_task(
        self: &Arc<Self>,
        id: &str,
        access: Access,
    ) -> Result<Ran, TaskError> {
        self.run_now_with_access(id, Some(access)).await
    }
}
