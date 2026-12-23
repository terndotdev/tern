//! The workflow streams of a session: the server's runs, followed on every
//! connection to a server that has workflows, and one run's steps, followed
//! while the UI has that run open. What the UI makes of them is the
//! scheduled feature's (`tern_scheduled::workflows`).

use super::*;
use tern_protocol::ids::WorkflowRunId;
use tern_protocol::workflow::{
    SUBSCRIBE_WORKFLOW_RUN, SUBSCRIBE_WORKFLOWS, WorkflowRunDetail, WorkflowRunRef,
    WorkflowRunsSnapshot,
};

/// What a server that has workflows sends of them. One without any
/// ([`ServerConfig::supports_workflows`]) is not asked, so it sends nothing.
#[derive(Debug)]
pub enum WorkflowEvent {
    /// The runs and what they ask, whole: first on each connection, and again
    /// each time they change.
    Runs(Box<WorkflowRunsSnapshot>),
    /// The connection is up, but the server refused or ended the stream of
    /// the runs, or sent some tern cannot read, so the last ones are out of
    /// date. [`Backend::follow_workflows`] asks again.
    RunsFailed(RpcError),
    /// The open run, whole, as [`Self::Runs`]. A run left since can still be
    /// on its way, so check which it is.
    Run(Box<WorkflowRunDetail>),
    /// As [`Self::RunsFailed`], for the open run.
    /// [`Backend::open_workflow_run`] asks again.
    RunFailed(WorkflowRunId, RpcError),
}

impl Backend {
    /// Follows `run`'s steps as well as the runs, on this connection and each
    /// one after it, in place of the run followed so far, or no run for
    /// `None`. They arrive as [`WorkflowEvent::Run`].
    pub fn open_workflow_run(&self, run: Option<WorkflowRunId>) {
        let _ = self.requests.send(Request::OpenWorkflowRun(run));
    }

    /// Asks for the server's runs again, as after
    /// [`WorkflowEvent::RunsFailed`]. Each connection asks on its own.
    pub fn follow_workflows(&self) {
        let _ = self.requests.send(Request::FollowWorkflows);
    }
}

/// The workflow streams of one connection. Dropping them ends them on the
/// server.
#[derive(Default)]
pub(super) struct WorkflowStreams {
    /// Whether the server said it has workflows.
    supported: bool,
    runs: Option<Subscription<WorkflowRunsSnapshot>>,
    open: Option<OpenRun>,
}

struct OpenRun {
    id: WorkflowRunId,
    details: Subscription<WorkflowRunDetail>,
    /// Whether a detail came. The server ends the stream after the last one,
    /// so an end after one is no failure.
    answered: bool,
}

// Opening a stream fails only once the connection is gone, and then the
// session ends with the reason, so `ok()` below hides nothing.
impl WorkflowStreams {
    /// Follows the runs, and `open`, now that the server said it has
    /// workflows. A config it sends again changes nothing.
    pub(super) fn start(&mut self, connection: &Connection, open: Option<&WorkflowRunId>) {
        if !self.supported {
            self.supported = true;
            self.follow(connection);
            self.open(connection, open);
        }
    }

    /// Follows the runs in place of the stream followed so far.
    pub(super) fn follow(&mut self, connection: &Connection) {
        if self.supported {
            self.runs = connection
                .subscribe(SUBSCRIBE_WORKFLOWS, serde_json::json!({}))
                .ok();
        }
    }

    /// Follows `run` in place of the one followed so far.
    pub(super) fn open(&mut self, connection: &Connection, run: Option<&WorkflowRunId>) {
        self.open = run.filter(|_| self.supported).and_then(|id| {
            let input = WorkflowRunRef { run_id: id.clone() };
            Some(OpenRun {
                id: id.clone(),
                details: connection.subscribe(SUBSCRIBE_WORKFLOW_RUN, input).ok()?,
                answered: false,
            })
        });
    }

    /// What the server sends next. Waits forever while nothing is followed.
    pub(super) async fn next(&mut self) -> WorkflowEvent {
        loop {
            let open = self.open.as_mut().map(|open| &mut open.details);
            let event = tokio::select! {
                item = next_item(self.runs.as_mut()) => self.runs_item(item),
                item = next_item(open) => self.open_item(item),
            };
            if let Some(event) = event {
                return event;
            }
        }
    }

    fn runs_item(
        &mut self,
        item: Option<Result<WorkflowRunsSnapshot, RpcError>>,
    ) -> Option<WorkflowEvent> {
        let error = match item {
            Some(Ok(runs)) => return Some(WorkflowEvent::Runs(Box::new(runs))),
            // The stream goes on, and the next ones may be readable.
            Some(Err(error @ RpcError::Decode(_))) => {
                return Some(WorkflowEvent::RunsFailed(error));
            }
            Some(Err(error)) => error,
            None => RpcError::Interrupted,
        };
        self.runs = None;
        lost(error).map(WorkflowEvent::RunsFailed)
    }

    fn open_item(
        &mut self,
        item: Option<Result<WorkflowRunDetail, RpcError>>,
    ) -> Option<WorkflowEvent> {
        let open = self.open.as_mut()?;
        let error = match item {
            Some(Ok(detail)) => {
                open.answered = true;
                return Some(WorkflowEvent::Run(Box::new(detail)));
            }
            // The stream goes on, as the runs' does.
            Some(Err(error @ RpcError::Decode(_))) => {
                return Some(WorkflowEvent::RunFailed(open.id.clone(), error));
            }
            Some(Err(error)) => Some(error),
            None => (!open.answered).then_some(RpcError::Interrupted),
        };
        let id = self.open.take()?.id;
        error
            .and_then(lost)
            .map(|error| WorkflowEvent::RunFailed(id, error))
    }
}

/// Why a stream ended, unless the connection did: the session ends then, and
/// says so itself.
fn lost(error: RpcError) -> Option<RpcError> {
    (!matches!(error, RpcError::Closed(_))).then_some(error)
}

/// The next item of a stream, or forever none when there is none.
async fn next_item<T: DeserializeOwned>(
    stream: Option<&mut Subscription<T>>,
) -> Option<Result<T, RpcError>> {
    match stream {
        Some(stream) => stream.next().await,
        None => std::future::pending().await,
    }
}

#[cfg(test)]
mod tests;
