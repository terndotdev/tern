//! The scheduled tasks as their server has them, and what the feature asks of it, on the
//! backend's call: a change to a task.

use std::pin::Pin;

use tern_backend::Backend;
use tern_core::RpcError;
use tern_protocol::scheduled_task::{
    DELETE_SCHEDULED_TASK, RUN_SCHEDULED_TASK_NOW, SET_SCHEDULED_TASK_ENABLED, ScheduledTaskList,
    ScheduledTaskRef, ScheduledTaskResult, SetScheduledTaskEnabled, UPSERT_SCHEDULED_TASK,
    UpsertScheduledTask,
};
use tokio::sync::oneshot;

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
/// [`tern_backend::Event::ScheduledTasks`].
#[derive(Debug)]
pub enum ScheduledTaskCall {
    Upsert(Box<UpsertScheduledTask>),
    SetEnabled(SetScheduledTaskEnabled),
    Delete(ScheduledTaskRef),
    RunNow(ScheduledTaskRef),
}

/// Changes a scheduled task. The call is sent at once; the answer says
/// whether the server took it.
pub fn call(
    backend: &Backend,
    call: ScheduledTaskCall,
) -> impl Future<Output = Result<(), String>> + use<> {
    let answer: Pin<Box<dyn Future<Output = Answer> + Send>> = match call {
        ScheduledTaskCall::Upsert(input) => {
            done(backend.call::<_, ScheduledTaskResult>(UPSERT_SCHEDULED_TASK, *input))
        }
        ScheduledTaskCall::SetEnabled(input) => {
            done(backend.call::<_, ScheduledTaskResult>(SET_SCHEDULED_TASK_ENABLED, input))
        }
        ScheduledTaskCall::Delete(input) => {
            done(backend.call::<_, serde_json::Value>(DELETE_SCHEDULED_TASK, input))
        }
        ScheduledTaskCall::RunNow(input) => {
            done(backend.call::<_, ScheduledTaskResult>(RUN_SCHEDULED_TASK_NOW, input))
        }
    };
    async move {
        match answer.await {
            Ok(result) => result.map_err(|error| error.to_string()),
            Err(_) => Err("the connection closed".to_owned()),
        }
    }
}

/// Whether the server took a call, or `Err` when the backend dropped it.
type Answer = Result<Result<(), RpcError>, oneshot::error::RecvError>;

/// Waits for the server's answer and keeps only whether it took the call.
fn done<T: Send + 'static>(
    answer: oneshot::Receiver<Result<T, RpcError>>,
) -> Pin<Box<dyn Future<Output = Answer> + Send>> {
    Box::pin(async move { answer.await.map(|result| result.map(drop)) })
}
