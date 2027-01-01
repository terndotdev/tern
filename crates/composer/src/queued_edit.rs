//! Editing a queued message in the composer, as upstream's
//! `QueuedRunsControl`: which one it holds, and what becomes of its text when
//! the edit is saved or overtaken by the queue. What the composer held before
//! waits among the drafts.

use tern_conversation_interface::QueuedText;
use tern_protocol::command::Command;
use tern_protocol::ids::{RunId, ThreadId};

use crate::command;

/// A queued message the composer holds for editing.
#[derive(Debug)]
pub struct QueuedEdit {
    run: RunId,
    /// The message's text when the edit began, to tell whether it changed.
    original: String,
}

impl QueuedEdit {
    /// Starts editing the message of `run`, which says `text`.
    pub fn new(run: RunId, text: String) -> Self {
        Self {
            run,
            original: text,
        }
    }

    /// The run the message edited starts.
    pub fn run(&self) -> &RunId {
        &self.run
    }

    /// Whether the message edited still waits in `queued`.
    pub fn waits_in(&self, queued: &[QueuedText]) -> bool {
        queued.iter().any(|message| message.run == self.run)
    }

    /// Ends the edit with `text` in the composer. Returns the command that
    /// saves it to `thread`, when it changes the message in `queued`.
    pub fn save(self, thread: ThreadId, queued: &[QueuedText], text: &str) -> Option<Command> {
        let message = queued.iter().find(|message| message.run == self.run)?;
        command::edit_queued(thread, message, text)
    }

    /// Whether `text`, which the composer holds as the message left the queue, as when its run
    /// started, is the user's to keep: a changed text stays, as upstream's, and an unchanged
    /// one gives the composer back what it held before.
    pub fn is_changed(&self, text: &str) -> bool {
        text != self.original && !text.trim().is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edit() -> QueuedEdit {
        QueuedEdit::new(RunId("first".into()), "queued".into())
    }

    fn queued(run: &RunId) -> QueuedText {
        QueuedText {
            run: run.clone(),
            text: "queued".into(),
            has_attachments: false,
            now: None,
        }
    }

    #[test]
    fn saving_sends_only_a_change_to_a_message_still_queued() {
        let (first, other) = (RunId("first".into()), RunId("other".into()));
        let thread = || ThreadId("thread".into());
        assert!(matches!(
            edit().save(thread(), &[queued(&first)], "changed"),
            Some(Command::QueuedRunEdit { run_id, text, .. }) if run_id == first && text == "changed"
        ));
        for (messages, text) in [([queued(&first)], "queued"), ([queued(&other)], "changed")] {
            assert_eq!(edit().save(thread(), &messages, text), None);
        }
    }

    #[test]
    fn a_changed_text_stays_when_its_message_leaves_the_queue() {
        for (text, stays) in [("changed", true), ("queued", false), (" \n", false)] {
            assert_eq!(edit().is_changed(text), stays, "{text:?}");
        }
    }
}
