//! What the workflows feature asks of the server, on the backend's streams
//! and the connection that is up. What is to be asked follows from [`Workflows`]
//! alone and comes as a [`Request`]. [`ask`] has the backend do it.

use tern_backend::{Backend, Session};
use tern_core::{RpcError, Unique};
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
use super::older::{OlderPage, PageId};
use super::state::library::{Ask, Browsing, ReadId, Reading, Said, Sample};
use super::state::{CommandId, Workflows};
use super::{Command, Done, Failure};

/// Something the app is to do on a server's backend. The functions here that say what is to
/// be asked give it, and [`ask`] does it.
#[derive(Debug, Clone, PartialEq)]
pub enum Request {
    /// Follow the steps of this run in place of the one that was followed, or of none.
    Open(Option<WorkflowRunId>),
    FollowRuns,
    FollowDefinitions,
    FollowTriggers,
    FollowCoordination,
    Ask(Question),
}

/// What the server gives one answer to, which comes as an [`Answered`] whatever becomes of
/// the connection.
#[derive(Debug, Clone, PartialEq)]
pub enum Question {
    Older {
        id: PageId,
        before: WorkflowHistoryCursor,
        /// How many runs to bring at least, if there are as many.
        wanted: usize,
    },
    Read {
        id: ReadId,
        ask: Ask,
    },
    /// What a workflow takes, for the form with this number.
    Startable {
        form: Unique,
        ask: Ask,
    },
    Send {
        id: CommandId,
        command: Box<Command>,
    },
}

/// The answer to a [`Question`].
#[derive(Debug)]
pub enum Answered {
    /// For [`Workflows::take_older`].
    Older(OlderPage),
    /// For [`Workflows::take_read`].
    Read(Reading),
    Startable {
        form: Unique,
        result: Result<Startable, Unready>,
    },
    /// For [`Workflows::finish`] or [`Workflows::finish_asked`].
    Sent(Answer),
}

/// How the server answered a command, for [`Workflows::finish`].
#[derive(Debug)]
pub struct Answer {
    pub command: CommandId,
    pub result: Result<Done, Failure>,
}

/// Does what `request` says on `backend`, on the connection that is up. What it asks goes on
/// no other connection, so a command that did not get through is never sent by itself later.
/// `None` for what has no answer of its own.
pub fn ask(
    backend: &Backend,
    request: Request,
) -> Option<impl Future<Output = Answered> + Send + use<>> {
    match request {
        Request::Open(run) => backend.open_workflow_run(run),
        Request::FollowRuns => backend.follow_workflows(),
        Request::FollowDefinitions => backend.follow_workflow_definitions(),
        Request::FollowTriggers => backend.follow_workflow_triggers(),
        Request::FollowCoordination => backend.follow_coordination(),
        Request::Ask(question) => return Some(answer(backend.session(), question)),
    }
    None
}

async fn answer(session: Option<Session>, question: Question) -> Answered {
    match question {
        Question::Older { id, before, wanted } => {
            let result = match session {
                Some(session) => older(&session, before, wanted).await,
                None => Err(RpcError::Interrupted),
            };
            Answered::Older(OlderPage { id, result })
        }
        Question::Read { id, ask } => {
            let result = match session {
                Some(session) => say(&session, &ask).await,
                None => Err(Failure::Offline),
            };
            Answered::Read(Reading { id, result })
        }
        Question::Startable { form, ask } => {
            let said = match session {
                Some(session) => say(&session, &ask).await,
                None => Err(Failure::Offline),
            };
            let result = said.map_err(Unready::from);
            let result = result.and_then(|said| Startable::of(ask, said).ok_or(Unready::Gone));
            Answered::Startable { form, result }
        }
        Question::Send { id, command } => {
            let result = match session {
                Some(session) => carry_out(&session, *command)
                    .await
                    .map_err(|error| Failure::undone(&error)),
                None => Err(Failure::Offline),
            };
            Answered::Sent(Answer {
                command: id,
                result,
            })
        }
    }
}

/// Puts `run` on screen, in place of the one that was, and has its steps followed.
/// `None` leaves the run, as when the user goes to another server: tern does not
/// remember which run was open on each. The run that is open already is asked for
/// again.
pub fn open(workflows: &mut Workflows, run: Option<WorkflowRunId>) -> Request {
    workflows.open(run.clone());
    Request::Open(run)
}

/// Asks for the runs again, after the server failed to send them
/// ([`super::state::Standing::Failed`]).
pub fn reload(workflows: &mut Workflows) -> Option<Request> {
    workflows.reload().then_some(Request::FollowRuns)
}

/// Asks for the next page of the runs that ended before those tern has. `None` while
/// one is on its way, once there is no more, or without a connection.
pub fn load_older(workflows: &mut Workflows) -> Option<Request> {
    let (id, before) = workflows.begin_older()?;
    let wanted = workflows.older().wanted();
    Some(Request::Ask(Question::Older { id, before, wanted }))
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
/// taken in as [`load_older`]'s are.
pub fn recheck(workflows: &mut Workflows) -> Vec<Request> {
    let open = workflows.take_recheck();
    let open = open.map(|run| Request::Open(Some(run)));
    let outdated = workflows.older().is_outdated();
    let older = outdated.then(|| load_older(workflows)).flatten();
    open.into_iter().chain(older).collect()
}

/// Asks for the definitions again: after the server failed to send them, and
/// as the user comes for them, since a file edited by hand shows no other way.
pub fn follow_definitions(workflows: &mut Workflows) -> Option<Request> {
    let asks = workflows.reload_definitions();
    asks.then_some(Request::FollowDefinitions)
}

/// Asks for the schedules again, after the server failed to send them.
pub fn follow_triggers(workflows: &mut Workflows) -> Option<Request> {
    workflows
        .reload_triggers()
        .then_some(Request::FollowTriggers)
}

/// Takes in what the user does in the library and reads the workflow that is
/// open ([`read`]).
pub fn browse(
    workflows: &mut Workflows,
    browsing: Browsing,
    sample: Option<&Sample>,
) -> Option<Request> {
    workflows.browse(browsing);
    read(workflows, sample)
}

/// Asks for the open workflow of the library. `None` when it was read, and
/// before the server said what it has, so this is asked for after all that a
/// server sends. The plan of one of tern's own needs a `sample`.
pub fn read(workflows: &mut Workflows, sample: Option<&Sample>) -> Option<Request> {
    let (id, ask) = workflows.begin_read(sample)?;
    Some(Request::Ask(Question::Read { id, ask }))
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

/// Asks what `workflow` takes, for the `form` to fill in. One of tern's own needs a
/// `sample`, as [`read`] does.
pub fn startable(
    workflows: &Workflows,
    form: Unique,
    workflow: &str,
    sample: Option<&Sample>,
) -> Result<Request, Unready> {
    let missing = match workflows.has_offers() {
        true => Unready::Gone,
        false => Unready::Failed(Failure::Offline),
    };
    let ask = workflows.ask(workflow, sample).ok_or(missing)??;
    Ok(Request::Ask(Question::Startable { form, ask }))
}

/// Sends `command`, and says which of those of its server it is. `None`, with nothing sent,
/// while a command that acts on the same is on its way.
pub fn send(workflows: &mut Workflows, command: Command) -> Option<(CommandId, Request)> {
    let id = workflows.begin(command.clone())?;
    let command = Box::new(command);
    Some((id, Request::Ask(Question::Send { id, command })))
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
