use tern_conversation::facts::Facts;
use tern_core::Unique;

/// One stream of a conversation's items. It gets another each time the server sends its thread
/// anew, so what comes of the one before changes nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamId(Unique);

/// What lasts until a conversation is of something else or its stream starts over.
pub(super) struct OnStream {
    id: StreamId,
    /// What the conversation said of itself last.
    facts: Facts,
    /// Whether a stop went out and the run has not ended yet.
    stopping: bool,
}

impl OnStream {
    pub(super) fn new() -> Self {
        Self {
            id: StreamId(Unique::fresh()),
            facts: Facts::none(),
            stopping: false,
        }
    }

    pub(super) fn id(&self) -> StreamId {
        self.id
    }

    pub(super) fn facts(&self) -> &Facts {
        &self.facts
    }

    /// Takes in what the conversation says of itself now, and drops what was done about
    /// something that is over.
    pub(super) fn hear(&mut self, facts: Facts) {
        let Facts {
            working,
            // Read from the facts as it is needed.
            completed: _,
        } = &facts;
        if !working {
            self.stopping = false;
        }
        self.facts = facts;
    }

    /// Notes a stop, unless one is on its way.
    pub(super) fn stop(&mut self) -> bool {
        !std::mem::replace(&mut self.stopping, true)
    }

    pub(super) fn stopping(&self) -> bool {
        self.stopping
    }

    /// The server refused something of the thread, which may have been the stop.
    pub(super) fn refused(&mut self) {
        self.stopping = false;
    }
}
