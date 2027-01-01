//! What the user does on the page of the workflows, which is all about the server on screen.
//! The app has the server do it or changes what it keeps of it.

use tern_protocol::ids::{ThreadId, WorkflowQuestionId, WorkflowRunId, WorkflowTriggerId};

use super::launch::{Startable, Unready};
use super::state::agents::AgentEditing;
use super::state::library::Browsing;
use super::state::{CommandId, Workflows};
use super::{Command, Done, Failure};

#[derive(Debug, Clone, PartialEq)]
pub enum Doing {
    /// Opens this run and follows its steps, or leaves the run or the coordinator that is
    /// open. The open run is asked for again.
    OpenRun(Option<WorkflowRunId>),
    /// Opens the workers of this coordinator in place of what is open.
    OpenWorkers(ThreadId),
    /// Picks a step of the open run, or none.
    PickStep(Option<String>),
    /// Asks again for what the server failed to send of the runs and the coordinators.
    Reload,
    LoadOlder,
    /// Asks for the definitions again, which also has what was edited by hand.
    FollowDefinitions,
    /// Asks for the schedules again after they failed to come.
    FollowSchedules,
    /// What the user does in the library.
    Browse(Browsing),
    /// Keeps what the user writes for a question.
    WriteReason {
        question: WorkflowQuestionId,
        reason: String,
    },
    /// What the user does about the agent of the picked step.
    EditAgent(AgentEditing),
    Act(Act),
    /// Puts away why this command came to nothing.
    Dismiss(CommandId),
}

/// What the user has the server do. It is sent once, however often it is asked for before
/// the server answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Act {
    /// Unless the choice still needs a reason, which the user is to write then.
    Answer {
        question: WorkflowQuestionId,
        choice: String,
    },
    Resume(WorkflowRunId),
    /// Has it start no further step.
    Pause(WorkflowRunId),
    Cancel(WorkflowRunId),
    Pin {
        run: WorkflowRunId,
        pinned: bool,
    },
    Rename {
        run: WorkflowRunId,
        title: String,
    },
    /// These threads of its steps go with it, once it is gone.
    Delete {
        run: WorkflowRunId,
        threads: Vec<ThreadId>,
    },
    /// Gives the steps the agent that was picked for them.
    ChangeAgents,
    /// Approves the open definition, by the hash of what the user read.
    Approve(String),
    /// By its name.
    RemoveDefinition(String),
    SwitchSchedule {
        trigger: WorkflowTriggerId,
        on: bool,
    },
    DeleteSchedule(WorkflowTriggerId),
}

impl Act {
    /// The command that does it on the server of `workflows`. `None` where it cannot be
    /// done now, or where the user is to write a reason first.
    pub fn command(self, workflows: &mut Workflows) -> Option<Command> {
        match self {
            Self::Answer { question, choice } => workflows.answer(&question, &choice),
            Self::Resume(run) => workflows.resume(&run),
            Self::Pause(run) => workflows.pause(&run),
            Self::Cancel(run) => workflows.cancel(&run),
            Self::Pin { run, pinned } => workflows.pin(&run, pinned),
            Self::Rename { run, title } => workflows.rename(&run, &title),
            // The threads go once the run is gone.
            Self::Delete { run, threads: _ } => workflows.delete(&run),
            Self::ChangeAgents => workflows.change_agents(),
            Self::Approve(hash) => workflows.approve(&hash),
            Self::RemoveDefinition(name) => workflows.remove_definition(&name),
            Self::SwitchSchedule { trigger, on } => workflows.switch_schedule(&trigger, on),
            Self::DeleteSchedule(trigger) => workflows.delete_schedule(&trigger),
        }
    }
}

/// What a form of the page asks, which hears once what came of it.
#[derive(Debug, Clone, PartialEq)]
pub enum FormAsks {
    /// What this workflow takes, for the user to fill in.
    WhatItTakes(String),
    Do(Box<Command>),
}

/// What a form hears.
#[derive(Debug, PartialEq)]
pub enum FormAnswer {
    Takes(Result<Startable, Unready>),
    Done(Result<Done, Failure>),
}

impl FormAsks {
    /// What the form hears where it cannot be asked: there is no connection to its server.
    pub fn offline(&self) -> FormAnswer {
        match self {
            Self::WhatItTakes(_) => FormAnswer::Takes(Err(Unready::Failed(Failure::Offline))),
            Self::Do(_) => FormAnswer::Done(Err(Failure::Offline)),
        }
    }
}
