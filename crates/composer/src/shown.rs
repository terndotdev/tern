//! What a composer goes by besides what it holds: the run, the queue and the question of the
//! conversation that it sends to.

pub use tern_conversation_interface::QuestionKey;
use tern_protocol::ids::RunId;
use tern_protocol::thread::PromptSuggestion;

use crate::composer_attachments::ComposerAttachments;
use crate::dispatch::UnderWay;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shown {
    /// The question that its text and its files answer.
    pub question: Option<Question>,
    /// The run whose queued message it holds to edit.
    pub editing: Option<RunId>,
    /// Whether the thread is at work, which a stop ends.
    pub working: bool,
    /// Whether a stop is on its way.
    pub stopping: bool,
    /// The run that a message sent now would meet.
    pub under_way: Option<UnderWay>,
    /// Whether it goes on with the queue that a stop held, as upstream's `canResume`, while it
    /// has nothing to send.
    pub resumes: bool,
    /// The next prompt to offer.
    pub suggestion: Option<PromptSuggestion>,
    /// Whether approvals wait that a message declines.
    pub declines: bool,
    /// Whether the thread can start a side chat.
    pub side_chats: bool,
    /// The folder that the agent works in, whose files the `@` menu offers, where there is one.
    pub folder: Option<String>,
}

/// A question that waits for its answer in a composer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Question {
    pub key: QuestionKey,
    /// Whether there is one before it to go back to.
    pub has_previous: bool,
    /// Whether files can go with its answer. None can where it takes only its options.
    pub takes_files: bool,
    /// Whether the answers are on their way.
    pub responding: bool,
    /// Whether the user can go on from it, without files attached and with some.
    pub moves_on: bool,
    pub moves_on_with_files: bool,
}

/// Where the user goes from the question shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// To the next one, or after the last to send the answers.
    Next,
    Previous,
}

/// Whether a composer takes files now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Intake {
    Open,
    /// There is no thread or new thread to attach to.
    Nowhere,
    /// The composer holds a queued message to edit, whose text alone changes.
    Editing,
    /// The question waiting takes only its options, or takes no answer
    /// anymore, so it takes no files, as upstream's.
    Question,
}

impl Shown {
    /// That of a composer with no conversation to send to.
    pub fn nothing() -> Self {
        Self {
            question: None,
            editing: None,
            working: false,
            stopping: false,
            under_way: None,
            resumes: false,
            suggestion: None,
            declines: false,
            side_chats: false,
            folder: None,
        }
    }

    /// Whether the composer takes files now, where there is a thread or a new one to attach to.
    pub fn intake(&self) -> Intake {
        if self.editing.is_some() {
            return Intake::Editing;
        }
        match &self.question {
            Some(question) if !question.takes_files => Intake::Question,
            _ => Intake::Open,
        }
    }
}

impl Question {
    /// Whether the user can go on from it with what is `attached`, or send the answers when it
    /// is the last.
    pub fn can_advance<P: Clone>(&self, attached: &ComposerAttachments<P>) -> bool {
        let moves_on = match attached.any_ready() {
            true => self.moves_on_with_files,
            false => self.moves_on,
        };
        moves_on && !attached.preparing()
    }
}

#[cfg(test)]
mod tests {
    use tern_protocol::ids::RuntimeRequestId;

    use super::*;
    use crate::attachments::attach;

    fn question(takes_files: bool) -> Question {
        Question {
            key: (RuntimeRequestId("request".into()), 0),
            has_previous: false,
            takes_files,
            responding: false,
            moves_on: false,
            moves_on_with_files: true,
        }
    }

    #[test]
    fn files_go_with_a_message_or_an_answer_that_takes_them_and_with_no_edit() {
        let shown = |question, editing: bool| Shown {
            question,
            editing: editing.then(|| RunId("run".into())),
            ..Shown::nothing()
        };
        for (question, editing, intake) in [
            (None, false, Intake::Open),
            (Some(question(true)), false, Intake::Open),
            (Some(question(false)), false, Intake::Question),
            (None, true, Intake::Editing),
            (Some(question(true)), true, Intake::Editing),
        ] {
            let shown = shown(question, editing);
            assert_eq!(shown.intake(), intake, "{shown:?}");
        }
    }

    #[test]
    fn a_question_is_left_once_its_files_are_read() {
        let mut attached = ComposerAttachments::<()>::default();
        assert!(!question(true).can_advance(&attached));
        let id = attached.begin("notes.md", false).id.clone();
        assert!(!question(true).can_advance(&attached));
        attached.finish(&id, attach("notes.md", b"Notes".to_vec()), None);
        assert!(question(true).can_advance(&attached));
        attached.begin("more.md", false);
        assert!(!question(true).can_advance(&attached));
    }
}
