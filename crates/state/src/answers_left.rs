//! What was given to the questions that waited as the user left their threads, for when they
//! come back. Of the question that showed, the composer's draft holds the answer.

use std::collections::HashMap;

use tern_conversation::facts::Facts;
use tern_protocol::ids::{CommandId, MessageId, ThreadId};

use super::answers::{Answers, File};
use super::{Pane, ServerId};

/// Both places have their own, as of the drafts.
pub(super) struct AnswersLeft(HashMap<(Pane, ThreadId), Left>);

struct Left {
    answers: Answers,
    /// The one that the answers on their way went to.
    server: Option<ServerId>,
}

impl AnswersLeft {
    pub(super) fn none() -> Self {
        Self(HashMap::new())
    }

    pub(super) fn keep(
        &mut self,
        pane: Pane,
        thread: ThreadId,
        answers: Answers,
        server: Option<ServerId>,
    ) {
        self.0.insert((pane, thread), Left { answers, server });
    }

    pub(super) fn take(&mut self, pane: Pane, thread: &ThreadId) -> Option<Answers> {
        let left = self.0.remove(&(pane, thread.clone()))?;
        Some(left.answers)
    }

    /// A server refused `command`, which may be one of these.
    pub(super) fn refused(&mut self, command: &CommandId) {
        for left in self.0.values_mut() {
            left.answers.refused(&Facts::none(), command);
        }
    }

    /// The approvals that were to be declined before this message wait for an answer again.
    pub(super) fn message_refused(&mut self, message: &MessageId) {
        for left in self.0.values_mut() {
            left.answers.message_refused(message);
        }
    }

    /// The connection to `server` is no more, so nobody hears how those went that were on
    /// their way there.
    pub(super) fn lose(&mut self, server: ServerId) {
        let left = self.0.values_mut();
        for left in left.filter(|left| left.server == Some(server)) {
            left.answers.lose_responses();
        }
    }

    pub(super) fn files(&self) -> impl Iterator<Item = &File> {
        self.0.values().flat_map(|left| left.answers.files())
    }

    /// The file `id` of one of them, to finish it.
    pub(super) fn file_mut(&mut self, id: &str) -> Option<&mut File> {
        let mut left = self.0.values_mut();
        left.find_map(|left| left.answers.file_mut(id))
    }
}
