use tern_conversation::facts::Facts;
use tern_core::Unique;

use super::answers::Answers;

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
    answers: Answers,
}

impl OnStream {
    pub(super) fn new() -> Self {
        Self {
            id: StreamId(Unique::fresh()),
            facts: Facts::none(),
            stopping: false,
            answers: Answers::none(),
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
            // The answers look at both.
            approvals: _,
            questions: _,
        } = &facts;
        if !working {
            self.stopping = false;
        }
        self.answers.hear(&facts);
        self.facts = facts;
    }

    pub(super) fn answers(&self) -> &Answers {
        &self.answers
    }

    /// The answers, with the facts they go by.
    pub(super) fn answers_mut(&mut self) -> (&mut Answers, &Facts) {
        (&mut self.answers, &self.facts)
    }

    /// Notes a stop, unless one is on its way.
    pub(super) fn stop(&mut self) -> bool {
        !std::mem::replace(&mut self.stopping, true)
    }

    pub(super) fn stopping(&self) -> bool {
        self.stopping
    }

    /// The server refused something of the thread, which may have been the stop or an answer.
    pub(super) fn refused(&mut self) {
        self.stopping = false;
        self.answers.refused();
    }
}
