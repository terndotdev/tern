//! What the workflows feature asks of the server, on the backend's streams
//! and the connection that is up.

use tern_backend::{Backend, Session};
use tern_core::RpcError;
use tern_protocol::ids::WorkflowRunId;
use tern_protocol::workflow::{
    ANSWER_WORKFLOW_QUESTION, CANCEL_WORKFLOW_RUN, PAUSE_WORKFLOW_RUN, PLAN_WORKFLOW,
    RESUME_WORKFLOW_RUN, RETRY_WORKFLOW_STEPS, SET_WORKFLOW_STEP_AGENTS, START_WORKFLOW,
    WITHDRAW_WORKFLOW_QUESTION, WORKFLOW_HISTORY, WorkflowHistoryInput, WorkflowPauseResult,
    WorkflowPlan, WorkflowPlanInput, WorkflowResumeResult,
};

use super::older::OlderPage;
use super::state::{CommandId, Workflows};
use super::{Command, Done, Failure};

/// How the server answered a command, for [`Workflows::finish`].
#[derive(Debug)]
pub struct Answer {
    pub(crate) command: CommandId,
    pub(crate) result: Result<Done, Failure>,
}

/// Puts `run` on screen, in place of the one that was, and follows its steps
/// from `backend`. `None` leaves the run, as when the user goes to another
/// server: tern does not remember which run was open on each. The run that
/// is open already is asked for again.
pub fn open(workflows: &mut Workflows, backend: &Backend, run: Option<WorkflowRunId>) {
    workflows.open(run.clone());
    backend.open_workflow_run(run);
}

/// Asks for the runs again, after the server failed to send them
/// ([`super::state::Standing::Failed`]).
pub fn reload(workflows: &mut Workflows, backend: &Backend) {
    if workflows.reload() {
        backend.follow_workflows();
    }
}

/// Asks for the next page of the runs that ended before those tern has, once
/// the answer is awaited, which [`Workflows::take_older`] takes in. `None`
/// while one is on its way, once there is no more, or without a connection.
pub fn load_older(
    workflows: &mut Workflows,
    backend: &Backend,
) -> Option<impl Future<Output = OlderPage> + use<>> {
    let session = backend.session()?;
    let (id, before) = workflows.begin_older()?;
    Some(async move {
        let input = WorkflowHistoryInput {
            before: Some(before),
        };
        OlderPage {
            id,
            result: session.call(WORKFLOW_HISTORY, input).await,
        }
    })
}

/// The plan a run started with `input` would follow, before anything starts.
/// Asking again does no harm, so an answer that got lost counts as no
/// connection.
pub fn plan(
    backend: &Backend,
    input: WorkflowPlanInput,
) -> impl Future<Output = Result<WorkflowPlan, Failure>> + use<> {
    let session = backend.session();
    async move {
        let session = session.ok_or(Failure::Offline)?;
        let plan = session.call(PLAN_WORKFLOW, input).await;
        plan.map_err(|error| match error {
            RpcError::Interrupted | RpcError::Closed(_) => Failure::Offline,
            error => Failure::said(&error),
        })
    }
}

/// Sends `command` on the connection that is up, once the answer is awaited,
/// which [`Workflows::finish`] takes in. It goes on no other connection, so
/// one that did not get through is never sent by itself later. `None`, with
/// nothing sent, while a command that acts on the same is on its way.
pub fn send(
    workflows: &mut Workflows,
    backend: &Backend,
    command: Command,
) -> Option<impl Future<Output = Answer> + use<>> {
    let id = workflows.begin(command.clone())?;
    let session = backend.session();
    Some(async move {
        let result = match session {
            Some(session) => carry_out(&session, command)
                .await
                .map_err(|error| Failure::undone(&error)),
            None => Err(Failure::Offline),
        };
        Answer {
            command: id,
            result,
        }
    })
}

async fn carry_out(session: &Session, command: Command) -> Result<Done, RpcError> {
    match command {
        Command::Start(input) => {
            let started = session.call(START_WORKFLOW, input).await?;
            Ok(Done::Started(started))
        }
        Command::Resume(input) => {
            let WorkflowResumeResult { resumed } = session.call(RESUME_WORKFLOW_RUN, input).await?;
            Ok(Done::Resumed(resumed))
        }
        Command::Pause(input) => {
            let WorkflowPauseResult { paused } = session.call(PAUSE_WORKFLOW_RUN, input).await?;
            Ok(Done::Paused(paused))
        }
        Command::SetAgents(input) => {
            let _: serde_json::Value = session.call(SET_WORKFLOW_STEP_AGENTS, input).await?;
            Ok(Done::AgentsChanged)
        }
        Command::RetryWithAgents(input) => {
            let _: serde_json::Value = session.call(RETRY_WORKFLOW_STEPS, input).await?;
            Ok(Done::AgentsChanged)
        }
        Command::Cancel(input) => {
            let _: serde_json::Value = session.call(CANCEL_WORKFLOW_RUN, input).await?;
            Ok(Done::Cancelled)
        }
        Command::Answer(input) => {
            let decision = session.call(ANSWER_WORKFLOW_QUESTION, input).await?;
            Ok(Done::Decided(decision))
        }
        Command::Withdraw(input) => {
            let decision = session.call(WITHDRAW_WORKFLOW_QUESTION, input).await?;
            Ok(Done::Decided(decision))
        }
    }
}

#[cfg(test)]
mod tests;
