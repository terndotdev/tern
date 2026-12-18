//! The commands the delegation tools send about a task they delegated, decided in the parent's
//! transaction: `delegated_task.completion-delivery.acknowledge` and `.dispose`
//! (`dispatchDelegatedTaskCompletionDeliveryResolution`), `delegated_task.wake-policy`
//! (`dispatchDelegatedTaskWakePolicy`), and the marker a cancel commits with the child's Stop
//! (`cancelDelegatedTask`).
//!
//! What they decide is `tern-server-threads-model`'s `threads::delegation::commands`; this
//! module reads the records through `Store`, allocates the wake's message id and takes a queued
//! wake run off the queue with `control::cancellation`.

use rusqlite::Transaction;
use tern_server_threads_model::threads::delegation::commands as decide;

use super::completion::Store;
use crate::threads::control;
use crate::threads::decide::{Event, Refusal};
use crate::turns::ids;

pub(crate) use tern_server_threads_model::threads::delegation::commands::{Decided, Resolution};

/// `dispatchDelegatedTaskCompletionDeliveryResolution`.
pub(crate) fn resolve(
    transaction: &Transaction<'_>,
    parent_id: &str,
    task_id: &str,
    resolution: &Resolution,
    now: &str,
) -> rusqlite::Result<Result<Decided, Refusal>> {
    decide::resolve(
        &mut Store(transaction),
        parent_id,
        task_id,
        resolution,
        now,
        ids::allocate_message,
        |wake_run| control::cancellation(transaction, parent_id, wake_run, now),
    )
}

/// `dispatchDelegatedTaskWakePolicy`: a task's wake changes, as a wait that ended without the
/// result asks; a result held for the live run that waited is delivered now.
pub(crate) fn wake_policy(
    transaction: &Transaction<'_>,
    parent_id: &str,
    task_id: &str,
    wake: &str,
    now: &str,
) -> rusqlite::Result<Result<Decided, Refusal>> {
    decide::wake_policy(
        &mut Store(transaction),
        parent_id,
        task_id,
        wake,
        now,
        ids::allocate_message,
    )
}

/// The marker `cancelDelegatedTask` commits with the child's Stop. `None` when the task already
/// has its result.
pub(crate) fn cancel_marker(
    transaction: &Transaction<'_>,
    parent_id: &str,
    task_id: &str,
    child_id: &str,
    now: &str,
) -> rusqlite::Result<Option<Event>> {
    decide::cancel_marker(&mut Store(transaction), parent_id, task_id, child_id, now)
}
