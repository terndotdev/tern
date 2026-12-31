use tern_conversation::facts::Facts;
use tern_core::Unique;
use tern_protocol::ids::CommandId;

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
    /// The stop that went out, until its run ended.
    stopping: Option<CommandId>,
    answers: Answers,
}

impl OnStream {
    pub(super) fn new() -> Self {
        Self {
            id: StreamId(Unique::fresh()),
            facts: Facts::none(),
            stopping: None,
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
            // What it lacks is looked for as this changes, by the state.
            loaded: _,
            working,
            // Read from the facts as it is needed.
            completed: _,
            // The answers look at both.
            approvals: _,
            questions: _,
            // The edit of a queued message, which outlasts the stream, looks at it.
            queued: _,
        } = &facts;
        if !working {
            self.stopping = None;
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

    /// Notes that `command` stops the run.
    pub(super) fn stop(&mut self, command: CommandId) {
        self.stopping = Some(command);
    }

    pub(super) fn stopping(&self) -> bool {
        self.stopping.is_some()
    }

    /// The server refused `command`, so what it was about can be done again. Tells whether
    /// that is the answer to questions.
    pub(super) fn refused(&mut self, command: &CommandId) -> bool {
        self.stopping.take_if(|stop| stop == command);
        self.answers.refused(&self.facts, command)
    }
}
