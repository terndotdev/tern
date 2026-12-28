//! What the workflows feature asks of the server, on the backend's streams
//! and the connection that is up.

use tern_backend::{Backend, Session};
use tern_core::RpcError;
use tern_protocol::ids::WorkflowRunId;
use tern_protocol::workflow::{
    ANSWER_WORKFLOW_QUESTION, APPROVE_WORKFLOW_DEFINITION, CANCEL_WORKFLOW_RUN,
    DELETE_WORKFLOW_RUN, DELETE_WORKFLOW_TRIGGER, PAUSE_WORKFLOW_RUN, PIN_WORKFLOW_RUN,
    PLAN_WORKFLOW, READ_WORKFLOW_DEFINITION, REMOVE_WORKFLOW_DEFINITION, RENAME_WORKFLOW_RUN,
    RESUME_WORKFLOW_RUN, RETRY_WORKFLOW_STEPS, SAVE_WORKFLOW_TRIGGER, SET_WORKFLOW_STEP_AGENTS,
    SET_WORKFLOW_TRIGGER_ENABLED, START_WORKFLOW, WITHDRAW_WORKFLOW_QUESTION, WORKFLOW_HISTORY,
    WorkflowHistoryCursor, WorkflowHistoryInput, WorkflowHistoryPage, WorkflowPauseResult,
    WorkflowPlanInput, WorkflowResumeResult,
};

use super::launch::{Startable, Unready};
use super::older::OlderPage;
use super::state::library::{Ask, Browsing, Reading, Said, Sample};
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
    let wanted = workflows.older().wanted();
    Some(async move {
        let result = older(&session, before, wanted).await;
        OlderPage { id, result }
    })
}

/// The runs that ended before `before`, a page of them, or as many pages as it
/// takes to have the `wanted` number.
async fn older(
    session: &Session,
    before: WorkflowHistoryCursor,
    wanted: usize,
) -> Result<WorkflowHistoryPage, RpcError> {
    let mut runs = Vec::new();
    let mut before = Some(before);
    loop {
        let input = WorkflowHistoryInput { before };
        let page: WorkflowHistoryPage = session.call(WORKFLOW_HISTORY, input).await?;
        let is_empty = page.runs.is_empty();
        runs.extend(page.runs);
        if runs.len() >= wanted || is_empty || page.next.is_none() {
            return Ok(WorkflowHistoryPage { runs, ..page });
        }
        before = page.next;
    }
}

/// Asks again for what a person may have changed or deleted once it had ended,
/// after the server sent its runs: the open run, and the older runs, which are
/// taken in as [`load_older`]'s are. `None` when none of those are out of date.
pub fn recheck(
    workflows: &mut Workflows,
    backend: &Backend,
) -> Option<impl Future<Output = OlderPage> + use<>> {
    if let Some(run) = workflows.take_recheck() {
        backend.open_workflow_run(Some(run));
    }
    let outdated = workflows.older().is_outdated();
    outdated.then(|| load_older(workflows, backend)).flatten()
}

/// Asks for the definitions again: after the server failed to send them, and
/// as the user comes for them, since a file edited by hand shows no other way.
pub fn follow_definitions(workflows: &mut Workflows, backend: &Backend) {
    if workflows.reload_definitions() {
        backend.follow_workflow_definitions();
    }
}

/// Asks for the schedules again, after the server failed to send them.
pub fn follow_triggers(workflows: &mut Workflows, backend: &Backend) {
    if workflows.reload_triggers() {
        backend.follow_workflow_triggers();
    }
}

/// Takes in what the user does in the library and reads the workflow that is
/// open ([`read`]).
pub fn browse(
    workflows: &mut Workflows,
    backend: &Backend,
    browsing: Browsing,
    sample: Option<&Sample>,
) -> Option<impl Future<Output = Reading> + use<>> {
    workflows.browse(browsing);
    read(workflows, backend, sample)
}

/// Asks for the open workflow of the library, once the answer is awaited,
/// which [`Workflows::take_read`] takes in. `None` when it was read, and
/// before the server said what it has, so this is asked for after all that a
/// server sends. The plan of one of tern's own needs a `sample`.
pub fn read(
    workflows: &mut Workflows,
    backend: &Backend,
    sample: Option<&Sample>,
) -> Option<impl Future<Output = Reading> + use<>> {
    let session = backend.session()?;
    let (id, ask) = workflows.begin_read(sample)?;
    Some(async move {
        let result = say(&session, &ask).await;
        Reading { id, result }
    })
}

/// What the server says of a workflow.
async fn say(session: &Session, ask: &Ask) -> Result<Said, Failure> {
    let said = match ask {
        Ask::Definition(definition) => {
            let detail = session
                .call(READ_WORKFLOW_DEFINITION, definition.clone())
                .await;
            detail.map(Said::Definition)
        }
        Ask::Plan(template, input) => {
            let input = WorkflowPlanInput {
                workflow: template.name.clone(),
                version: template.version,
                input: input.clone(),
            };
            session.call(PLAN_WORKFLOW, input).await.map(Said::Plan)
        }
    };
    said.map_err(|error| unread(&error))
}

/// Why something was not read. Asking again does no harm, so an answer that
/// got lost counts as no connection.
fn unread(error: &RpcError) -> Failure {
    match error {
        RpcError::Interrupted | RpcError::Closed(_) => Failure::Offline,
        error => Failure::said(error),
    }
}

/// Asks what `workflow` takes, for a form to fill in, once the answer is
/// awaited. One of tern's own needs a `sample`, as [`read`] does.
pub fn startable(
    workflows: &Workflows,
    backend: &Backend,
    workflow: &str,
    sample: Option<&Sample>,
) -> impl Future<Output = Result<Startable, Unready>> + use<> {
    let session = backend.session();
    let ask = workflows.ask(workflow, sample);
    let missing = match workflows.has_offers() {
        true => Unready::Gone,
        false => Unready::Failed(Failure::Offline),
    };
    async move {
        let session = session.ok_or(Unready::Failed(Failure::Offline))?;
        let ask = ask.ok_or(missing)??;
        let said = say(&session, &ask).await?;
        Startable::of(ask, said).ok_or(Unready::Gone)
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
        Command::Pin(input) => {
            let _: serde_json::Value = session.call(PIN_WORKFLOW_RUN, input).await?;
            Ok(Done::Edited)
        }
        Command::Rename(input) => {
            let _: serde_json::Value = session.call(RENAME_WORKFLOW_RUN, input).await?;
            Ok(Done::Edited)
        }
        Command::Delete(input) => {
            let _: serde_json::Value = session.call(DELETE_WORKFLOW_RUN, input).await?;
            Ok(Done::Deleted)
        }
        Command::Answer(input) => {
            let decision = session.call(ANSWER_WORKFLOW_QUESTION, input).await?;
            Ok(Done::Decided(decision))
        }
        Command::Withdraw(input) => {
            let decision = session.call(WITHDRAW_WORKFLOW_QUESTION, input).await?;
            Ok(Done::Decided(decision))
        }
        Command::Approve(input) => {
            let detail = session.call(APPROVE_WORKFLOW_DEFINITION, input).await?;
            Ok(Done::Approved(detail))
        }
        Command::SaveTrigger(input) => {
            let trigger = session.call(SAVE_WORKFLOW_TRIGGER, input).await?;
            Ok(Done::Scheduled(trigger))
        }
        Command::SwitchTrigger(input) => {
            let trigger = session.call(SET_WORKFLOW_TRIGGER_ENABLED, input).await?;
            Ok(Done::Scheduled(trigger))
        }
        Command::DeleteTrigger(input) => {
            let _: serde_json::Value = session.call(DELETE_WORKFLOW_TRIGGER, input).await?;
            Ok(Done::Unscheduled)
        }
        Command::RemoveDefinition(input) => {
            let _: serde_json::Value = session.call(REMOVE_WORKFLOW_DEFINITION, input).await?;
            Ok(Done::Removed)
        }
    }
}

#[cfg(test)]
mod tests;
