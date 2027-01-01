//! What the window has to know of a conversation, whose items go from the server straight to
//! its view: little enough to be told again each time that something of it is another.

use std::sync::Arc;

use tern_protocol::ids::{RunId, RuntimeRequestId};
use tern_protocol::thread::{
    MessageRole, ResponseCapabilityKind, RunStatus, ThreadChange, ThreadStreamItem,
    TurnItemContent, UserInputQuestion,
};

use crate::context::ContextUsage;
use crate::thread::{PendingQuestions, QueuedText, Thread};

/// What a conversation says of itself to the window.
#[derive(Debug, Clone, PartialEq)]
pub struct Facts {
    /// Whether the thread is there, as its first snapshot came.
    pub loaded: bool,
    /// Whether a run is under way or about to be ([`Thread::is_working`]).
    pub working: bool,
    /// The run that a message sent now would meet.
    pub under_way: Option<UnderWay>,
    /// The latest run, once it completed and nothing waits for the user: the one whose
    /// suggested prompt is of use.
    ///
    /// Ported from the checks around `usePromptSuggestion` in
    /// `upstream/apps/web/src/components/chat/ChatComposer.tsx`.
    pub completed: Option<RunId>,
    /// The approvals that wait, the oldest first.
    pub approvals: Vec<WaitingApproval>,
    /// The questions that wait, the oldest first.
    pub questions: Arc<[WaitingQuestions]>,
    /// The messages that wait in the queue, in the order they go.
    pub queued: Arc<[QueuedText]>,
    /// The agent of the run under way, while it does not answer.
    pub silence: Option<Silence>,
    /// How full the model's context is, if its provider reported that. To read it goes through
    /// the whole thread, so it is read with the rows, once for all items that came together.
    pub context: Option<ContextUsage>,
}

/// An agent that has not answered for a while. The server says so, and nobody knows why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Silence {
    /// What the agent goes by: the id of its provider instance, until the window puts the name
    /// the user gave it in its place.
    pub agent: String,
    /// ISO 8601.
    pub since: String,
}

/// A run under way, as a message meets it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnderWay {
    /// Whether the message can steer it, or has to wait for it ([`Thread::can_steer`]).
    pub can_steer: bool,
}

/// An approval that the provider waits on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WaitingApproval {
    pub request: RuntimeRequestId,
    /// Whether an answer can still reach the provider.
    pub can_respond: bool,
}

/// [`PendingQuestions`] on their own.
#[derive(Debug, Clone, PartialEq)]
pub struct WaitingQuestions {
    pub request: RuntimeRequestId,
    pub questions: Vec<UserInputQuestion>,
    pub can_respond: bool,
}

impl WaitingQuestions {
    pub fn as_pending(&self) -> PendingQuestions<'_> {
        PendingQuestions {
            request_id: &self.request,
            questions: &self.questions,
            can_respond: self.can_respond,
        }
    }
}

impl Facts {
    /// Those of a thread whose stream has said nothing yet.
    pub fn none() -> Self {
        Self {
            loaded: false,
            working: false,
            under_way: None,
            completed: None,
            approvals: Vec::new(),
            questions: Arc::from([]),
            queued: Arc::from([]),
            silence: None,
            context: None,
        }
    }

    /// Those of `thread`, whose `context` was read with the rows.
    pub fn of(thread: &Thread, context: Option<ContextUsage>) -> Self {
        let working = thread.is_working();
        let approvals = thread.waiting_approvals();
        let approvals: Vec<_> = approvals
            .map(|request| WaitingApproval {
                request: request.id.clone(),
                can_respond: request.response_capability.kind == ResponseCapabilityKind::Live,
            })
            .collect();
        let questions = thread.pending_questions().into_iter();
        let questions: Arc<[_]> = questions
            .map(|pending| WaitingQuestions {
                request: pending.request_id.clone(),
                questions: pending.questions.to_vec(),
                can_respond: pending.can_respond,
            })
            .collect();
        let is_idle = !working && approvals.is_empty() && questions.is_empty();
        Self {
            loaded: thread.projection.is_some(),
            working,
            under_way: thread.run_under_way().then(|| UnderWay {
                can_steer: thread.can_steer(),
            }),
            completed: is_idle.then(|| thread.completed_run().cloned()).flatten(),
            approvals,
            questions,
            queued: thread.queued_texts().into(),
            silence: thread.silence(),
            context,
        }
    }

    /// Whether `item` can have changed them, but for the context. A long answer streams in
    /// thousands of items that cannot, and reading them anew goes through the whole thread.
    pub fn follow(item: &ThreadStreamItem) -> bool {
        let event = match item {
            ThreadStreamItem::Snapshot { .. } => return true,
            ThreadStreamItem::Synchronized | ThreadStreamItem::Unknown => return false,
            ThreadStreamItem::Event { event, .. } => event,
        };
        match &event.change {
            ThreadChange::Run(_) | ThreadChange::RuntimeRequest(_) => true,
            ThreadChange::TurnItem(item) => matches!(
                item.content,
                // A question waits only once its item says what is asked.
                TurnItemContent::UserInputRequest { .. }
                    // These two keep a run from being steered.
                    | TurnItemContent::RunInterruptRequest
                    | TurnItemContent::Compaction { .. }
            ),
            // One that waits in the queue may read differently.
            ThreadChange::Message(message) => message.role == MessageRole::User,
            // What the provider of a run can do, whether it takes something now, and when its
            // agent falls silent. A queue rests in a thread that is in the archive.
            ThreadChange::Thread(_)
            | ThreadChange::ProviderSession(_)
            | ThreadChange::ProviderSessionDetached(_)
            | ThreadChange::ProviderThread(_)
            | ThreadChange::ProviderTurn { .. } => true,
            ThreadChange::RunAttempt(_)
            | ThreadChange::Subagent(_)
            | ThreadChange::CheckpointScope(_)
            | ThreadChange::Checkpoint(_)
            | ThreadChange::Other => false,
        }
    }
}

impl Thread {
    /// The latest run, if it completed.
    fn completed_run(&self) -> Option<&RunId> {
        let runs = &self.projection.as_ref()?.runs;
        let latest = runs.iter().max_by_key(|run| run.ordinal)?;
        (latest.status == RunStatus::Completed).then_some(&latest.id)
    }
}

#[cfg(test)]
mod tests;
