use tern_git::status_reads::GitReads;

use super::ServerId;
use super::watches::Watches;

/// What lasts until the window works on another server or the connection to this one
/// drops. The next connection gets another, so nothing that was asked over the one
/// before is taken for its answer.
pub(super) struct OnLink {
    server: ServerId,
    git: GitReads,
    watches: Watches,
}

impl OnLink {
    pub(super) fn new(server: ServerId) -> Self {
        Self {
            server,
            git: GitReads::default(),
            watches: Watches::none(),
        }
    }

    pub(super) fn server(&self) -> ServerId {
        self.server
    }

    /// What is known of the folders of its threads.
    pub(super) fn git(&self) -> &GitReads {
        &self.git
    }

    pub(super) fn git_mut(&mut self) -> &mut GitReads {
        &mut self.git
    }

    /// What it streams for as long as that shows.
    pub(super) fn watches(&self) -> &Watches {
        &self.watches
    }

    pub(super) fn watches_mut(&mut self) -> &mut Watches {
        &mut self.watches
    }
}
