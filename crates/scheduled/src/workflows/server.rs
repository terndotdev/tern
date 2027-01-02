//! What the workflows feature asks of the server, on the backend's streams
//! and the connection that is up. What is to be asked follows from [`Workflows`]
//! alone and comes as a [`Request`]. [`ask`] has the backend do it.

use tern_core::Unique;
use tern_protocol::ids::WorkflowRunId;
use tern_protocol::workflow::WorkflowHistoryCursor;

use super::launch::{Startable, Unready};
use super::older::{OlderPage, PageId};
use super::state::library::{Ask, Browsing, ReadId, Reading, Sample};
use super::state::{CommandId, Workflows};
use super::{Command, Done, Failure};

#[cfg(not(target_family = "wasm"))]
mod calls;

#[cfg(not(target_family = "wasm"))]
pub use calls::ask;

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

// They play the server on a real socket.
#[cfg(not(target_family = "wasm"))]
#[cfg(test)]
mod tests;
