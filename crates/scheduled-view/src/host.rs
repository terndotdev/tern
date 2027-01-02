//! What the scheduled tasks section reads from the app and asks of it: the
//! active server's tasks, the projects and models a task can use, and the
//! threads its runs went to. The app keeps it in a
//! [`Content`](crate::content::Content).

use std::collections::HashMap;

use tern_protocol::ids::{ProjectId, ScheduledTaskId, ThreadId};
use tern_protocol::shell::ModelSelection;
use tern_providers_interface::ModelChoice;
pub use tern_scheduled::server::ScheduledState;
use tern_scheduled::server::ScheduledTaskCall;
use tern_ui::Sends;
use tokio::sync::oneshot;

/// A project a task can run in.
#[derive(Debug, Clone, PartialEq)]
pub struct TaskProject {
    pub id: ProjectId,
    pub title: String,
    /// Its folder, where its branches are listed.
    pub root: String,
}

/// What the task form offers on the active server.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TaskChoices {
    /// Whether the server is connected, so a change can reach it.
    pub connected: bool,
    pub projects: Vec<TaskProject>,
    /// The models of the providers that can run now.
    pub models: Vec<ModelChoice>,
    /// The model that a new task starts with by its project, as a new thread there would.
    pub defaults: HashMap<ProjectId, ModelSelection>,
}

/// Tells a server from the others tern follows, through every connection to
/// it.
#[derive(Debug, Clone, PartialEq)]
pub struct ServerId {
    /// Where tern reaches it.
    pub address: String,
    /// The id it gives itself, once it said so.
    pub environment: Option<String>,
}

impl ServerId {
    /// Whether both are one server. Another one can come to answer at the same
    /// address, which their own ids tell once both are known.
    pub(crate) fn is(&self, other: &Self) -> bool {
        let own = self.environment.as_ref().zip(other.environment.as_ref());
        self.address == other.address && own.is_none_or(|(one, other)| one == other)
    }
}

/// What the server on screen has for the tasks.
#[derive(Debug, Clone, Default)]
pub struct OfServer {
    /// `None` without a server.
    pub id: Option<ServerId>,
    pub choices: TaskChoices,
    /// The threads that the latest runs of the tasks went to, by the task, where they are
    /// listed.
    pub latest_runs: HashMap<ScheduledTaskId, ThreadId>,
    /// What the user asks of it.
    pub asks: Sends<Ask>,
}

impl OfServer {
    /// Whether the views draw it as they draw `other`.
    pub(crate) fn shows_the_same(&self, other: &Self) -> bool {
        let Self {
            id,
            choices,
            latest_runs,
            // It goes by the server alone.
            asks: _,
        } = self;
        (id, choices, latest_runs) == (&other.id, &other.choices, &other.latest_runs)
    }
}

/// What the user asks of the server on screen, with where its answer goes. That ends without
/// one when the server could not be asked.
pub enum Ask {
    /// To change a scheduled task.
    Call(ScheduledTaskCall, oneshot::Sender<Result<(), String>>),
    /// To find the branch that the runs in this folder branch from, and whether it is in a
    /// repository.
    FindBase(String, oneshot::Sender<(Option<String>, bool)>),
    /// To leave the settings for a thread.
    OpenThread(ThreadId),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_server_is_known_again_through_another_connection() {
        let server = |address: &str, environment: Option<&str>| ServerId {
            address: address.into(),
            environment: environment.map(str::to_owned),
        };
        let home = server("ws://home", Some("home"));
        assert!(home.is(&home));
        // Paired again, it is yet to say which it is.
        assert!(home.is(&server("ws://home", None)));
        assert!(server("ws://home", None).is(&home));
        for other in [
            server("ws://there", Some("there")),
            server("ws://there", None),
            // Another one took the address.
            server("ws://home", Some("there")),
        ] {
            assert!(!home.is(&other), "{other:?}");
        }
    }
}
