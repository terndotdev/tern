//! The scheduled tasks as their server has them, and what the feature asks of it, on the
//! backend's call: a change to a task.

use tern_protocol::scheduled_task::{
    ScheduledTaskList, ScheduledTaskRef, SetScheduledTaskEnabled, UpsertScheduledTask,
};

#[cfg(not(target_family = "wasm"))]
mod calls;

#[cfg(not(target_family = "wasm"))]
pub use calls::call;

/// Where a server's scheduled tasks are.
#[derive(Debug, Clone, Default)]
pub enum ScheduledState {
    #[default]
    Loading,
    /// The server has none to offer, as an older one.
    Unavailable,
    Loaded(ScheduledTaskList),
}

/// A change to a scheduled task. The list after it arrives as
/// `tern_backend::Event::ScheduledTasks`.
#[derive(Debug)]
pub enum ScheduledTaskCall {
    Upsert(Box<UpsertScheduledTask>),
    SetEnabled(SetScheduledTaskEnabled),
    Delete(ScheduledTaskRef),
    RunNow(ScheduledTaskRef),
}
