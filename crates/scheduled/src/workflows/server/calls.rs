//! Has the backend do what a [`Request`] says, on the connection that is up.

use tern_backend::{Backend, Session};
use tern_core::RpcError;
use tern_protocol::workflow::{
    ANSWER_WORKFLOW_QUESTION, APPROVE_WORKFLOW_DEFINITION, CANCEL_WORKFLOW_RUN,
    DELETE_WORKFLOW_RUN, DELETE_WORKFLOW_TRIGGER, PAUSE_WORKFLOW_RUN, PIN_WORKFLOW_RUN,
    PLAN_WORKFLOW, READ_WORKFLOW_DEFINITION, REMOVE_WORKFLOW_DEFINITION, RENAME_WORKFLOW_RUN,
    RESUME_WORKFLOW_RUN, RETRY_WORKFLOW_STEPS, SAVE_WORKFLOW_TRIGGER, SET_WORKFLOW_STEP_AGENTS,
    SET_WORKFLOW_TRIGGER_ENABLED, START_WORKFLOW, WITHDRAW_WORKFLOW_QUESTION, WORKFLOW_HISTORY,
    WorkflowHistoryCursor, WorkflowHistoryInput, WorkflowHistoryPage, WorkflowPauseResult,
    WorkflowPlanInput, WorkflowResumeResult,
};

use super::{Answer, Answered, Question, Request};
use crate::workflows::launch::{Startable, Unready};
use crate::workflows::older::OlderPage;
use crate::workflows::state::library::{Ask, Reading, Said};
use crate::workflows::{Command, Done, Failure};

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
