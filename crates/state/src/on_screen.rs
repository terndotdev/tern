use tern_protocol::command::Command;
use tern_protocol::ids::CommandId;
use tern_sidebar::awaited::{Awaited, Leaving, Origin};

use super::{Effect, Out};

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

    /// Ends the wait for `command`, and says what comes of its answer, which
    /// only what waited still knows.
    pub(super) fn answer(&mut self, command: &CommandId, taken: bool) -> Out {
        let mut out = Out::nothing();
        if taken {
            let deleted = self.awaited.deleted_by(command).cloned();
            out.effects.extend(deleted.map(Effect::ThreadDeleted));
            let leaving = self.awaited.leaving_with(command).cloned();
            let open = leaving.map(|leaving| Effect::OpenAfter(Box::new(leaving)));
            out.effects.extend(open);
        } else {
            out.refused = self.awaited.origin_of(command);
        }
        self.awaited.answer(command, taken);
        out
    }

    pub(super) fn awaited(&self) -> &Awaited {
        &self.awaited
    }
}
