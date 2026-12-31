use tern_protocol::command::Command;
use tern_protocol::ids::CommandId;
use tern_sidebar::awaited::{Awaited, Leaving, Origin};

/// What lasts until the window works on another server.
pub(super) struct OnScreen {
    /// The actions on its threads that it has not answered yet.
    awaited: Awaited,
}

impl OnScreen {
    pub(super) fn new() -> Self {
        Self {
            awaited: Awaited::none(),
        }
    }

    pub(super) fn send(&mut self, command: Command, origin: Origin) {
        self.awaited.send(command, origin);
    }

    pub(super) fn leave(&mut self, leaving: Leaving) {
        self.awaited.leave(leaving);
    }

    pub(super) fn stay(&mut self) {
        self.awaited.stay();
    }

    pub(super) fn answer(&mut self, command: &CommandId, taken: bool) {
        self.awaited.answer(command, taken);
    }

    pub(super) fn awaited(&self) -> &Awaited {
        &self.awaited
    }
}
