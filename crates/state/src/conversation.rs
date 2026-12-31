//! What the main conversation is given of what the window knows.

use tern_protocol::shell::ThreadShell;

use super::{Server, State};

/// The items of its thread are not here: they go from the server straight to the view.
#[derive(Debug, PartialEq)]
pub struct Conversation {
    /// The thread as the server lists it, which says when its usage limit resets.
    pub row: Option<ThreadShell>,
    /// Whether the user can go back to an earlier message.
    pub can_rewind: bool,
    /// Whether the server forks side chats, once it said.
    pub forks_side_chats: Option<bool>,
    /// Whether a new thread can start without its project.
    pub offers_no_project: bool,
}

impl State {
    pub(super) fn conversation(&self) -> Conversation {
        let server = self.servers.active();
        Conversation {
            row: self.selected_thread().cloned(),
            can_rewind: self.can_rewind(),
            forks_side_chats: server.and_then(Server::forks_side_chats),
            offers_no_project: server.is_some_and(Server::offers_no_project),
        }
    }

    /// Only a provider that says so cannot.
    fn can_rewind(&self) -> bool {
        let models = self.servers.active().and_then(Server::models);
        let shown = self.selected_thread().zip(models);
        shown.is_none_or(|(thread, models)| models.can_rewind(&thread.model_selection))
    }
}
