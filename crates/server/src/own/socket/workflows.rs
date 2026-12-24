//! Workflows on the socket (`tern_protocol::workflow`): what the client asks goes to
//! `scheduled_tasks::workflows::requests`, and a stream sends the whole view again each time it
//! changed.

use serde::Serialize;
use serde_json::Value;
use serde_json::value::RawValue;
use tern_protocol::workflow::{
    SUBSCRIBE_WORKFLOW_RUN, WorkflowRequestError, WorkflowRunRef, WorkflowWorktreeState,
};
use tokio::sync::mpsc;

use super::{RequestKey, Socket, envelope};
use crate::own::scheduled_tasks::workflows::questions::Person;
use crate::own::scheduled_tasks::workflows::requests;

pub(super) async fn call(
    socket: &Socket,
    id: &RequestKey,
    method: &str,
    payload: Option<&RawValue>,
) {
    let own = &socket.own;
    let who = person(socket).await;
    let (engine, worktrees) = (&own.workflows, &own.workflow_worktrees);
    let answer = requests::call(engine, &own.threads, worktrees, method, payload, who).await;
    socket.finish_answer(id, answer).await;
}

/// Who asks, as others read who decided a question.
async fn person(socket: &Socket) -> Person {
    let access = socket.own.access.clone();
    let session_id = socket.caller.auth_session_id.clone();
    let session = session_id.clone();
    let label = tokio::task::spawn_blocking(move || access.client_name(&session))
        .await
        .unwrap_or_default();
    Person {
        session_id,
        label,
        may_start: socket
            .scopes
            .iter()
            .any(|scope| scope == "orchestration:operate"),
    }
}

/// `workflows.subscribe`: the runs and the open questions, for as long as the client listens.
pub(super) async fn runs(socket: &Socket, id: &RequestKey, acks: mpsc::UnboundedReceiver<()>) {
    let workflows = &socket.own.workflows;
    stream(socket, id, acks, || workflows.overview(), |_| false).await;
}

/// `workflows.subscribeTriggers`: the schedules that start workflows, for as long as the client
/// listens.
pub(super) async fn triggers(socket: &Socket, id: &RequestKey, acks: mpsc::UnboundedReceiver<()>) {
    let workflows = &socket.own.workflows;
    stream(socket, id, acks, || workflows.schedules(), |_| false).await;
}

/// `workflows.subscribeDefinitions`: the workflows people and agents define, for as long as the
/// client listens.
pub(super) async fn definitions(
    socket: &Socket,
    id: &RequestKey,
    acks: mpsc::UnboundedReceiver<()>,
) {
    let workflows = &socket.own.workflows;
    stream(socket, id, acks, || workflows.definitions(), |_| false).await;
}

/// `workflows.subscribeRun`: one run, until it has ended and nothing is left of its worktrees.
pub(super) async fn run(
    socket: &Socket,
    id: &RequestKey,
    payload: Option<&RawValue>,
    acks: mpsc::UnboundedReceiver<()>,
) {
    let Some(input) = requests::read::<WorkflowRunRef>(payload) else {
        let defect = requests::mismatch(SUBSCRIBE_WORKFLOW_RUN);
        return socket.finish_defect(id, &defect).await;
    };
    let workflows = &socket.own.workflows;
    stream(
        socket,
        id,
        acks,
        || workflows.detail(input.run_id.as_str()),
        |detail| {
            let mut worktrees = detail.worktrees.iter();
            detail.run.status.has_ended()
                && worktrees.all(|worktree| worktree.state == WorkflowWorktreeState::Removed)
        },
    )
    .await;
}

/// Sends what `read` reads, then again whenever a write changed it, one chunk per ack with only
/// the latest. Ends after the one that is the `last`.
async fn stream<T, E, Read>(
    socket: &Socket,
    id: &RequestKey,
    mut acks: mpsc::UnboundedReceiver<()>,
    read: impl Fn() -> Read,
    last: impl Fn(&T) -> bool,
) where
    T: Serialize,
    E: Into<WorkflowRequestError>,
    Read: Future<Output = Result<T, E>>,
{
    // Watched before the first read, so a write after it is not missed.
    let mut changes = socket.own.workflows.store().changes();
    let mut sent: Option<Value> = None;
    loop {
        let view = match read().await {
            Ok(view) => view,
            Err(error) => return socket.finish(id, Err(requests::refusal(error))).await,
        };
        let last = last(&view);
        let view = match serde_json::to_value(view) {
            Ok(view) => view,
            Err(error) => return socket.finish_defect(id, &error.to_string()).await,
        };
        // A write of another run moves the revision, and nothing the client has not seen.
        let mut content = view.clone();
        if let Some(content) = content.as_object_mut() {
            content.shift_remove("revision");
        }
        if sent.as_ref() != Some(&content) {
            sent = Some(content);
            socket.send(envelope::chunk(id, &[view])).await;
            if acks.recv().await.is_none() {
                return;
            }
        }
        if last {
            return socket.finish(id, Ok(Value::Null)).await;
        }
        if changes.changed().await.is_err() {
            return;
        }
    }
}
