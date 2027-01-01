use tern_conversation::facts::Facts;
use tern_core::Unique;
use tern_protocol::ids::CommandId;

use super::answers::{Answers, Carried, QuestionKey};

/// One stream of a conversation's items. It gets another each time the server sends its thread
/// anew, so what comes of the one before changes nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamId(Unique);

impl StreamId {
    /// Another than any before.
    pub fn fresh() -> Self {
        Self(Unique::fresh())
    }
}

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
            id: StreamId::fresh(),
            facts: Facts::none(),
            stopping: None,
            answers: Answers::none(),
        }
    }

    /// That of a thread which the user comes back to, with the `answers` that they left.
    pub(super) fn come_back(answers: Answers) -> Self {
        Self {
            answers,
            ..Self::new()
        }
    }

    /// The answers to keep as the user leaves, if anything waits for one.
    pub(super) fn leave(self) -> Option<Answers> {
        let answers = self.answers.put_by(&self.facts);
        (!answers.is_idle()).then_some(answers)
    }

    /// The next stream of the same thread.
    pub(super) fn start_over(&mut self) {
        let answers = std::mem::replace(&mut self.answers, Answers::none());
        *self = Self {
            answers: answers.carried_on(&self.facts),
            ..Self::new()
        };
    }

    pub(super) fn id(&self) -> StreamId {
        self.id
    }

    pub(super) fn facts(&self) -> &Facts {
        &self.facts
    }

    /// Takes in what the conversation says of itself now, and drops what was done about
    /// something that is over. Gives the question that shows if it did as the stream before
    /// ended.
    #[must_use]
    pub(super) fn hear(&mut self, facts: Facts) -> Option<(QuestionKey, Carried)> {
        let Facts {
            // What it lacks is looked for as this changes, by the state.
            loaded: _,
            working,
            // Both are read from the facts as they are needed.
            under_way: _,
            completed: _,
            // The answers look at both.
            approvals: _,
            questions: _,
            // The edit of a queued message, which outlasts the stream, looks at it.
            queued: _,
            // The composer goes on with it.
            queue_held: _,
            // Read from the facts as it is drawn.
            silence: _,
            // The thread panel is given it.
            context: _,
        } = &facts;
        if !working {
            self.stopping = None;
        }
        let carried = self.answers.hear(&facts);
        self.facts = facts;
        carried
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
