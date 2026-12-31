use tern_connections::servers::ServerProject;
use tern_core::command::Attempt;

/// Something that failed, as the sidebar's footer says it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub attempt: Attempt,
    pub reason: String,
    /// The name of the server that refused it, unless it is the one on screen.
    pub server: Option<String>,
    /// The project whose folder the server did not find, which is what the footer
    /// then says, with a button that changes the folder.
    pub without_folder: Option<ServerProject>,
}

impl From<String> for Failure {
    /// A failure of something that was neither a message nor a change.
    fn from(reason: String) -> Self {
        Self {
            attempt: Attempt::Action,
            reason,
            server: None,
            without_folder: None,
        }
    }
}

impl From<&str> for Failure {
    fn from(reason: &str) -> Self {
        reason.to_owned().into()
    }
}
