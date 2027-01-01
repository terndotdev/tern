//! What the window has to know of a conversation, whose items go from the server straight to
//! its view: little enough to be told again each time that something of it is another.

use tern_protocol::ids::RunId;
use tern_protocol::thread::{RunStatus, ThreadChange, ThreadStreamItem, TurnItemContent};

use crate::thread::Thread;

/// What a conversation says of itself to the window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Facts {
    /// Whether a run is under way or about to be ([`Thread::is_working`]).
    pub working: bool,
    /// The latest run, once it completed and nothing waits for the user: the one whose
    /// suggested prompt is of use.
    pub completed: Option<RunId>,
}

impl Facts {
    /// Those of a thread whose stream has said nothing yet.
    pub fn none() -> Self {
        Self {
            working: false,
            completed: None,
        }
    }

    pub fn of(thread: &Thread) -> Self {
        let working = thread.is_working();
        Self {
            working,
            completed: (!working)
                .then(|| thread.completed_run().cloned())
                .flatten(),
        }
    }

    /// Whether `item` can have changed them. A long answer streams in thousands of items that
    /// cannot, and reading them anew goes through the whole thread.
    pub fn follow(item: &ThreadStreamItem) -> bool {
        let event = match item {
            ThreadStreamItem::Snapshot { .. } => return true,
            ThreadStreamItem::Synchronized | ThreadStreamItem::Unknown => return false,
            ThreadStreamItem::Event { event, .. } => event,
        };
        match &event.change {
            ThreadChange::Run(_) | ThreadChange::RuntimeRequest(_) => true,
            // A question waits only once its item says what is asked.
            ThreadChange::TurnItem(item) => {
                matches!(item.content, TurnItemContent::UserInputRequest { .. })
            }
            ThreadChange::RunAttempt(_)
            | ThreadChange::Message(_)
            | ThreadChange::Thread(_)
            | ThreadChange::ProviderSession(_)
            | ThreadChange::ProviderSessionDetached(_)
            | ThreadChange::ProviderThread(_)
            | ThreadChange::ProviderTurn { .. }
            | ThreadChange::Subagent(_)
            | ThreadChange::CheckpointScope(_)
            | ThreadChange::Checkpoint(_)
            | ThreadChange::Other => false,
        }
    }
}

impl Thread {
    /// The latest run, if it completed and no approval or question waits.
    ///
    /// Ported from the checks around `usePromptSuggestion` in
    /// `upstream/apps/web/src/components/chat/ChatComposer.tsx`.
    fn completed_run(&self) -> Option<&RunId> {
        let projection = self.projection.as_ref()?;
        let latest = projection.runs.iter().max_by_key(|run| run.ordinal)?;
        let waits =
            || self.waiting_approvals().next().is_some() || !self.pending_questions().is_empty();
        (latest.status == RunStatus::Completed && !waits()).then_some(&latest.id)
    }
}

#[cfg(test)]
mod tests;
