//! The messages waiting behind a run, and whether one can join it now.

use tern_protocol::thread::ConversationMessage;

use super::*;
use crate::facts::Silence;
use crate::user_message;

impl Thread {
    /// The messages waiting in the queue, in the order they will go. They join
    /// the conversation when their run starts.
    pub fn queued_messages(&self) -> Vec<QueuedMessage<'_>> {
        let Some(projection) = &self.projection else {
            return Vec::new();
        };
        let steer_target = steer_target(projection);
        // As `canSendNow` in upstream's `deriveThreadQueueWorkflowState`.
        let starts_now = active_run(projection).is_none()
            && projection.thread.archived_at.is_none()
            && projection.thread.deleted_at.is_none();
        queued(projection)
            .into_iter()
            .map(|(run, message)| {
                let (_, attribution) = user_message::presentation(
                    &message.text,
                    &message.id.0,
                    message.created_by.as_deref(),
                    message.creation_source.as_deref(),
                    message.scheduled_task_id.is_some(),
                );
                let automatic_delivery =
                    message.delegated_completion.is_some() || message.notification.is_some();
                QueuedMessage {
                    run: &run.id,
                    text: &message.text,
                    attachments: message
                        .attachments
                        .iter()
                        .filter_map(SentAttachment::from_value)
                        .collect(),
                    steer_into: steer_target.filter(|_| !run.fresh_context && !automatic_delivery),
                    starts_now,
                    attribution,
                    scheduled_task: message.scheduled_task_id.as_ref(),
                    sender: user_message::sender(
                        message.linked_sender.as_ref(),
                        message.sender_thread_id.as_ref(),
                    )
                    .filter(|_| attribution == Some(Attribution::Agent)),
                }
            })
            .collect()
    }

    /// What an edit has to know of them.
    pub(crate) fn queued_texts(&self) -> Vec<QueuedText> {
        let Some(projection) = &self.projection else {
            return Vec::new();
        };
        let queued = queued(projection).into_iter();
        queued
            .map(|(run, message)| QueuedText {
                run: run.id.clone(),
                text: message.text.clone(),
                has_attachments: (message.attachments.iter())
                    .any(|attachment| SentAttachment::from_value(attachment).is_some()),
            })
            .collect()
    }

    /// Whether a run is under way that a message sent now would meet, as
    /// upstream's composer reads `phase === "running" || "connecting"`.
    pub fn run_under_way(&self) -> bool {
        self.projection
            .as_ref()
            .is_some_and(|projection| active_run(projection).is_some())
    }

    /// Whether a message sent now can steer the run under way, or must wait
    /// for it.
    ///
    /// Ported from `threadCanSteer` in
    /// `upstream/packages/client-runtime/src/state/threadWorkflows.ts`.
    pub fn can_steer(&self) -> bool {
        let Some(projection) = &self.projection else {
            return true;
        };
        let Some(active) = active_run(projection) else {
            return true;
        };
        let turns = provider_session(projection, active).map(|session| &session.capabilities.turns);
        // A steer sent before the session attaches can wait for its turn.
        if turns.is_some_and(|turns| !supports_steering(turns)) {
            return false;
        }
        if stop_requested(projection, active) {
            return false;
        }
        !compaction_blocks_steering(
            projection,
            active,
            turns.is_some_and(|turns| turns.active_steering_during_compaction),
        )
    }

    /// The agent of the run under way, while the server says that it does not answer.
    pub(crate) fn silence(&self) -> Option<Silence> {
        let projection = self.projection.as_ref()?;
        let active = active_run(projection)?;
        let session = provider_session(projection, active)?;
        Some(Silence {
            agent: active.provider_instance_id.clone()?,
            since: session.silent_since.clone()?,
        })
    }

    /// Whether queued messages wait for the user to resume the queue, as they
    /// do after a stop.
    pub fn queue_held(&self) -> bool {
        self.projection
            .iter()
            .flat_map(|projection| &projection.runs)
            .any(|run| run.status == RunStatus::Queued && run.queue_held)
    }
}

/// The run under way a queued message can join now, if any.
///
/// Ported from `deriveThreadQueueWorkflowState` in
/// `upstream/packages/client-runtime/src/state/threadWorkflows.ts`, short of
/// compaction, which tern does not start.
pub(super) fn steer_target(projection: &ThreadProjection) -> Option<&RunId> {
    let active = active_run(projection)?;
    if stop_requested(projection, active) {
        return None;
    }
    let turns = provider_session(projection, active).map(|session| &session.capabilities.turns);
    let can_steer = turns.is_some_and(supports_steering);
    let steerable_turn = active.status == RunStatus::Running
        && active.active_attempt_id.as_ref().is_some_and(|attempt| {
            projection.provider_turns.iter().any(|turn| {
                turn.run_attempt_id.as_ref() == Some(attempt) && turn.status == "running"
            })
        });
    let starting = matches!(active.status, RunStatus::Preparing | RunStatus::Starting);
    // Before the session attaches, a steer can wait for its provider turn.
    let allowed = (starting && (turns.is_none() || can_steer)) || (steerable_turn && can_steer);
    allowed.then_some(&active.id)
}

/// The run under way: the latest one preparing, starting, running or
/// waiting.
fn active_run(projection: &ThreadProjection) -> Option<&Run> {
    projection.runs.iter().rev().find(|run| {
        matches!(
            run.status,
            RunStatus::Preparing | RunStatus::Starting | RunStatus::Running | RunStatus::Waiting
        )
    })
}

/// Whether the provider takes new input into a turn, as it goes or by
/// interrupting and starting it again.
fn supports_steering(turns: &TurnCapabilities) -> bool {
    turns.supports_active_steering
        || (turns.supports_interrupt && turns.supports_steering_by_interrupt_restart)
}

/// Whether Stop has reached `run`. The server refuses to steer into it,
/// though it still reads as running.
pub(super) fn stop_requested(projection: &ThreadProjection, run: &Run) -> bool {
    projection
        .turn_items
        .iter()
        .any(|item| item.run_id.as_ref() == Some(&run.id) && is_interrupt_request(item))
}

/// Whether a compaction keeps `active` from taking a steer: a `/compact` the
/// user sent until it settles, and an automatic one unless the provider says
/// a steer leaves it running. A run that is itself a `/compact` takes none.
///
/// Ported from `compactionBlocksSteering` in
/// `upstream/packages/client-runtime/src/state/composerDispatch.ts`, with the
/// two states `ChatView.tsx` reads from the turn items.
fn compaction_blocks_steering(
    projection: &ThreadProjection,
    active: &Run,
    steers_during_compaction: bool,
) -> bool {
    let compactions = || {
        projection.turn_items.iter().filter(|item| {
            item.run_id.as_ref() == Some(&active.id)
                && matches!(item.content, TurnItemContent::Compaction { .. })
        })
    };
    let settled = compactions().any(|item| {
        matches!(
            item.status,
            TurnItemStatus::Completed
                | TurnItemStatus::Failed
                | TurnItemStatus::Interrupted
                | TurnItemStatus::Cancelled
        )
    });
    let running = compactions().any(|item| item.status == TurnItemStatus::Running);
    let compact_command = projection.messages.iter().any(|message| {
        message.role == MessageRole::User
            && message.run_id.as_ref() == Some(&active.id)
            && message.attachments.is_empty()
            && is_compact_command(&message.text)
    });
    if compact_command && !settled {
        return true;
    }
    running && (!steers_during_compaction || compact_command)
}

/// Whether `text` asks the provider to compact, as `/compact` at its start.
fn is_compact_command(text: &str) -> bool {
    let text = text.trim();
    text.get(..8)
        .is_some_and(|command| command.eq_ignore_ascii_case("/compact"))
        && text[8..].chars().next().is_none_or(char::is_whitespace)
}

/// The provider session serving `active`, or else the thread's latest live
/// one.
///
/// Ported from `resolveThreadProviderSession` in
/// `upstream/packages/client-runtime/src/state/threadWorkflows.ts`.
pub(super) fn provider_session<'a>(
    projection: &'a ThreadProjection,
    active: &Run,
) -> Option<&'a ProviderSession> {
    let provider_thread_id = active
        .provider_thread_id
        .as_ref()
        .or(projection.thread.active_provider_thread_id.as_ref());
    let provider_thread = provider_thread_id
        .and_then(|id| {
            projection
                .provider_threads
                .iter()
                .find(|thread| &thread.id == id)
        })
        .or_else(|| {
            projection.provider_threads.iter().find(|thread| {
                thread.app_thread_id.as_ref() == Some(&projection.thread.id)
                    && thread.provider_session_id.is_some()
            })
        });
    match provider_thread.and_then(|thread| thread.provider_session_id.as_ref()) {
        Some(id) => projection
            .provider_sessions
            .iter()
            .find(|session| &session.id == id),
        None => projection
            .provider_sessions
            .iter()
            .rev()
            .find(|session| session.status != "stopped" && session.status != "error"),
    }
}

/// The user's messages that wait in the queue with the runs they start, in the order they go.
/// It looks for the runs first: few wait in a thread of many, and mostly none.
fn queued(projection: &ThreadProjection) -> Vec<(&Run, &ConversationMessage)> {
    // As `deriveThreadQueueWorkflowState` in
    // `upstream/packages/client-runtime/src/state/threadWorkflows.ts`.
    let runs = projection.runs.iter();
    let runs: Vec<&Run> = runs.filter(|run| run.status == RunStatus::Queued).collect();
    if runs.is_empty() {
        return Vec::new();
    }
    let mut queued: Vec<_> = projection
        .messages
        .iter()
        .filter(|message| message.role == MessageRole::User)
        .filter_map(|message| {
            let run = runs
                .iter()
                .find(|run| Some(&run.id) == message.run_id.as_ref())?;
            Some((*run, message))
        })
        .collect();
    queued.sort_by_key(|(run, _)| (run.queue_position.unwrap_or(run.ordinal), run.ordinal));
    queued
}
