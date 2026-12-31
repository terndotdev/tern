//! Editing a queued message in the composer, as upstream's
//! `QueuedRunsControl`: which one it holds, what it held before, and what
//! each becomes when the edit is saved, cancelled or overtaken by the queue.

use tern_conversation_interface::QueuedMessage;
use tern_protocol::command::Command;
use tern_protocol::ids::{RunId, ThreadId};

use crate::command;
use crate::drafts::Draft;

/// A queued message the composer holds for editing, with what the composer
/// held before, which comes back once the edit is saved or cancelled.
#[derive(Debug)]
pub struct QueuedEdit<A> {
    run: RunId,
    /// The message's text when the edit began, to tell whether it changed.
    original: String,
    stash: Draft<A>,
}

/// What the composer holds once an edit's message left the queue.
#[derive(Debug, PartialEq)]
pub enum Overtaken<A> {
    /// The changed text, with what the composer held before after it.
    Kept(Draft<A>),
    /// What the composer held before, as the text had not changed.
    Discarded(Draft<A>),
}

impl<A> QueuedEdit<A> {
    /// Starts editing the message of `run`, which says `text`, keeping
    /// `held`, what the composer holds.
    pub fn new(run: RunId, text: String, held: Draft<A>) -> Self {
        Self {
            run,
            original: text,
            stash: held,
        }
    }

    /// Moves on to the message of `run`, which says `text`. What the
    /// composer held before the first edit stays kept.
    pub fn switch_to(self, run: RunId, text: String) -> Self {
        Self::new(run, text, self.stash)
    }

    /// The run the message edited starts.
    pub fn run(&self) -> &RunId {
        &self.run
    }

    /// The attachments of what the composer held before, to finish one that was on its way in.
    pub fn attachments_mut(&mut self) -> impl Iterator<Item = &mut A> {
        self.stash.attachments.iter_mut()
    }

    /// Whether the message edited still waits in `queued`.
    pub fn waits_in(&self, queued: &[QueuedMessage<'_>]) -> bool {
        queued.iter().any(|message| *message.run == self.run)
    }

    /// Ends the edit without saving it, and returns what the composer held
    /// before.
    pub fn cancel(self) -> Draft<A> {
        self.stash
    }

    /// Ends the edit with `text` in the composer. Returns the command that
    /// saves it to `thread`, when it changes the message in `queued`, and
    /// what the composer held before.
    pub fn save(
        self,
        thread: Option<ThreadId>,
        queued: &[QueuedMessage<'_>],
        text: &str,
    ) -> (Option<Command>, Draft<A>) {
        let command = thread.and_then(|thread| {
            let message = queued.iter().find(|message| *message.run == self.run)?;
            command::edit_queued(thread, message, text)
        });
        (command, self.stash)
    }

    /// Ends an edit whose message left the queue, as when its run started,
    /// with `text` in the composer: a changed text stays, as upstream's, and
    /// an unchanged one gives the composer back what it held.
    pub fn overtaken(self, text: String) -> Overtaken<A> {
        if text == self.original || text.trim().is_empty() {
            return Overtaken::Discarded(self.stash);
        }
        // The draft the edit set aside follows the kept edit.
        let draft = self.stash.text.trim();
        Overtaken::Kept(Draft {
            text: if draft.is_empty() {
                text
            } else {
                format!("{text}\n\n{draft}")
            },
            attachments: self.stash.attachments,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft(text: &str) -> Draft<&'static str> {
        Draft {
            text: text.into(),
            attachments: vec!["notes.md"],
        }
    }

    fn edit(held: &str) -> QueuedEdit<&'static str> {
        QueuedEdit::new(RunId("first".into()), "queued".into(), draft(held))
    }

    fn queued(run: &RunId) -> QueuedMessage<'_> {
        QueuedMessage {
            run,
            text: "queued",
            attachments: Vec::new(),
            steer_into: None,
            starts_now: false,
            attribution: None,
            scheduled_task: None,
            sender: None,
        }
    }

    #[test]
    fn moving_to_another_message_keeps_the_first_draft() {
        let edit = edit("mine").switch_to(RunId("second".into()), "other".into());
        assert_eq!(edit.run(), &RunId("second".into()));
        assert_eq!(edit.cancel(), draft("mine"));
    }

    #[test]
    fn saving_sends_only_a_change_to_a_message_still_queued() {
        let (first, other) = (RunId("first".into()), RunId("other".into()));
        let thread = || Some(ThreadId("thread".into()));
        let (command, held) = edit("mine").save(thread(), &[queued(&first)], "changed");
        assert!(matches!(
            command,
            Some(Command::QueuedRunEdit { run_id, text, .. }) if run_id == first && text == "changed"
        ));
        assert_eq!(held, draft("mine"));
        for (messages, text) in [([queued(&first)], "queued"), ([queued(&other)], "changed")] {
            let (command, held) = edit("mine").save(thread(), &messages, text);
            assert_eq!(command, None);
            assert_eq!(held, draft("mine"));
        }
    }

    #[test]
    fn a_changed_text_stays_when_its_message_leaves_the_queue() {
        assert_eq!(
            edit(" mine \n").overtaken("changed".into()),
            Overtaken::Kept(draft("changed\n\nmine"))
        );
        assert_eq!(
            edit(" ").overtaken("changed".into()),
            Overtaken::Kept(draft("changed"))
        );
        for text in ["queued", " \n"] {
            assert_eq!(
                edit("mine").overtaken(text.into()),
                Overtaken::Discarded(draft("mine"))
            );
        }
    }
}
