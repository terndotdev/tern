//! One thread's conversation, kept current from the thread stream.
//!
//! Ported from `upstream/packages/client-runtime/src/state/orchestrationV2Projection.ts`
//! and the visibility rules in `upstream/packages/shared/src/orchestrationV2Timeline.ts`.

use std::collections::HashMap;

use tern_protocol::command::ContextRecord;
use tern_protocol::ids::{RunId, RuntimeRequestId, ScheduledTaskId, ThreadId, TurnItemId};

use crate::timeline::{self, Entry};
use crate::user_message::{Attribution, SteerMark};
use tern_l10n::Locale;
use tern_protocol::thread::{
    ApprovalDecision, ApprovalOption, MessageRole, PlanStep, ProjectedTurnItem, ProviderSession,
    ResponseCapabilityKind, Run, RunAttempt, RunAttemptStatus, RunStatus, RuntimeRequestKind,
    RuntimeRequestStatus, ThreadChange, ThreadProjection, ThreadStreamItem, TurnCapabilities,
    TurnItem, TurnItemContent, TurnItemStatus, TurnItemVisibility, UserInputQuestion,
    UserMessageInputIntent,
};

pub use tern_conversation_interface::{
    QueuedMessage, QueuedText, Sender, SendsNow, SentAttachment,
};

mod history;
mod queue;
mod requests;
mod restart;

pub use restart::RestartRetry;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Thread {
    /// The last change applied. Pass as `after_sequence` to resume.
    pub sequence: u64,
    /// `None` until the first snapshot lands.
    pub projection: Option<ThreadProjection>,
    /// Whether the thread is current as of the moment the client subscribed.
    pub synchronized: bool,
    /// The older rows the server holds beyond the snapshot's.
    history: history::History,
}

/// Who wrote a [`Message`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Author {
    User,
    Assistant,
}

/// One message of the conversation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message<'a> {
    pub id: &'a TurnItemId,
    pub author: Author,
    pub text: &'a str,
    /// For a user message, who sent it when it was not the user.
    pub attribution: Option<Attribution>,
    /// For a message an agent sent, the thread it sent it from.
    pub sender: Option<Sender<'a>>,
    /// For a message that steered a running turn, its mark.
    pub steer: Option<SteerMark>,
    /// Whether more of the text is still on its way.
    pub streaming: bool,
    /// What came with it, such as images.
    pub attachments: Vec<SentAttachment<'a>>,
    /// For a user message, the records its context links name, such as its
    /// images' chips.
    pub context: &'a [ContextRecord],
    /// For a finished answer, the thread and run a fork from it starts at.
    pub fork: Option<(&'a ThreadId, &'a RunId)>,
    /// For an answer, its status when it did not complete, such as
    /// `interrupted`.
    pub unfinished: Option<&'static str>,
    /// ISO 8601: when it last changed.
    pub updated_at: Option<&'a str>,
    /// For a user message a schedule sent, its task.
    pub scheduled_task: Option<&'a ScheduledTaskId>,
    /// ISO 8601: when it started.
    pub started_at: Option<&'a str>,
    /// The run it starts or answers in.
    pub run: Option<&'a RunId>,
}

/// An approval the provider waits on.
#[derive(Debug, Clone, PartialEq)]
pub struct PendingApproval<'a> {
    pub request_id: &'a RuntimeRequestId,
    /// The turn item that asked, whose step the approval's own row stands
    /// for while it waits.
    pub item: Option<&'a TurnItemId>,
    pub kind: RuntimeRequestKind,
    /// What it asks to do, such as the command to run.
    pub prompt: Option<&'a str>,
    /// For one of tern's own tools, the name to show beside `prompt`, which
    /// then says in the reader's language what the call would do.
    pub server: Option<&'static str>,
    pub reason: Option<&'a str>,
    /// The choices to offer, in the order to show them.
    pub options: Vec<ApprovalOption>,
    /// Whether an answer can still reach the provider. When its process is
    /// gone, only interrupting or restarting the run helps.
    pub can_respond: bool,
}

impl PendingApproval<'_> {
    /// The usual choices, for a request that brings none of its own.
    fn default_options(locale: Locale) -> Vec<ApprovalOption> {
        [
            (ApprovalDecision::Cancel, "Cancel", "취소"),
            (ApprovalDecision::Decline, "Decline", "거절"),
            (
                ApprovalDecision::AcceptForSession,
                "Always allow this session",
                "이 세션 동안 항상 허용",
            ),
            (ApprovalDecision::Accept, "Approve", "승인"),
        ]
        .into_iter()
        .map(|(decision, english, korean)| ApprovalOption {
            decision,
            label: match locale {
                Locale::English => english,
                Locale::Korean => korean,
            }
            .to_owned(),
            warning: None,
        })
        .collect()
    }
}

/// Questions the provider waits on answers to.
#[derive(Debug, Clone, PartialEq)]
pub struct PendingQuestions<'a> {
    pub request_id: &'a RuntimeRequestId,
    pub questions: &'a [UserInputQuestion],
    /// Whether answers can still reach the provider.
    pub can_respond: bool,
}

impl Thread {
    /// Applies one stream item and reports whether the thread changed.
    pub fn apply(&mut self, item: ThreadStreamItem) -> bool {
        match item {
            ThreadStreamItem::Snapshot {
                snapshot_sequence,
                projection,
                history_cursor,
                has_more_history,
                questions,
            } => {
                self.sequence = snapshot_sequence;
                // Pages loaded before are gone with the rows they joined.
                self.history = history::History::new(
                    history_cursor,
                    has_more_history,
                    questions.unwrap_or_default(),
                    &projection.visible_turn_items,
                );
                self.projection = Some(*projection);
                true
            }
            ThreadStreamItem::Synchronized => {
                self.synchronized = true;
                false
            }
            ThreadStreamItem::Event { sequence, event } => {
                // A snapshot or an earlier event already covers it.
                if sequence <= self.sequence {
                    return false;
                }
                self.sequence = sequence;
                match &mut self.projection {
                    Some(projection) if projection.thread.id == event.thread_id => {
                        self.history.follow(&event.change);
                        apply_change(projection, event.change)
                    }
                    _ => false,
                }
            }
            ThreadStreamItem::Unknown => false,
        }
    }

    /// Whether a run is under way or about to be. A held queue waits for the
    /// user, so it is not work.
    pub fn is_working(&self) -> bool {
        self.projection
            .iter()
            .flat_map(|projection| &projection.runs)
            .any(|run| run.status.is_live() && !(run.status == RunStatus::Queued && run.queue_held))
    }

    /// The conversation in display order, with tern's labels in English.
    pub fn timeline(&self) -> Vec<Entry<'_>> {
        static NONE: std::sync::LazyLock<HashMap<TurnItemId, TurnItem>> =
            std::sync::LazyLock::new(HashMap::new);
        self.timeline_with(&NONE, None, Locale::English)
    }

    /// The conversation in display order, with the details of `fetched` items,
    /// paths under `root` relative to it, and tern's labels in `locale`.
    pub fn timeline_with<'a>(
        &'a self,
        fetched: &'a HashMap<TurnItemId, TurnItem>,
        root: Option<&str>,
        locale: Locale,
    ) -> Vec<Entry<'a>> {
        let Some(projection) = self.projection.as_ref() else {
            return Vec::new();
        };
        let entries = timeline::entries(&projection.visible_turn_items, fetched, root, locale);
        // A request still waiting shows as its own row at the end, with its
        // choices, as upstream's pending approval row; its step would say it
        // twice.
        let pending: std::collections::HashSet<&TurnItemId> = self
            .pending_approvals(locale)
            .iter()
            .filter_map(|approval| approval.item)
            .collect();
        timeline::without_steps(entries, &pending)
    }

    /// The id the provider itself gives the conversation, such as the
    /// session a CLI resumes, once the thread's provider thread names one.
    pub fn provider_session_id(&self) -> Option<&str> {
        let projection = self.projection.as_ref()?;
        let active = projection.thread.active_provider_thread_id.as_ref()?;
        projection
            .provider_threads
            .iter()
            .find(|thread| &thread.id == active)?
            .native_thread_ref
            .as_ref()?
            .get("nativeId")?
            .as_str()
    }

    /// The agent's task list as it last wrote it: the newest list in the
    /// conversation, which the agent rewrites as it works. A thread whose
    /// agent keeps none has none.
    pub fn task_list(&self) -> Option<&[PlanStep]> {
        self.projection
            .as_ref()?
            .visible_turn_items
            .iter()
            .rev()
            .find_map(|row| match &row.item.content {
                TurnItemContent::TodoList { steps } => Some(steps.as_slice()),
                _ => None,
            })
    }

    /// The messages of the conversation in display order.
    pub fn messages(&self) -> impl Iterator<Item = Message<'_>> {
        self.timeline().into_iter().filter_map(|entry| match entry {
            Entry::Message(message) => Some(message),
            _ => None,
        })
    }
}

fn apply_change(projection: &mut ThreadProjection, change: ThreadChange) -> bool {
    match change {
        ThreadChange::Run(run) => {
            let left_the_queue = run.status != RunStatus::Queued
                && projection
                    .runs
                    .iter()
                    .any(|known| known.id == run.id && known.status == RunStatus::Queued);
            let id = run.id.clone();
            upsert(&mut projection.runs, run, |run| &run.id);
            drop_hidden_rows(projection);
            if left_the_queue {
                restore_queued_input(projection, &id);
            }
            true
        }
        ThreadChange::RunAttempt(attempt) => {
            upsert(&mut projection.attempts, attempt, |attempt| &attempt.id);
            drop_hidden_rows(projection);
            true
        }
        ThreadChange::TurnItem(item) => {
            let item = *item;
            // Streamed updates land on the newest items, so search from the end.
            let known = projection
                .turn_items
                .iter()
                .rposition(|known| known.id == item.id);
            // Only interrupt requests can change whether another item shows.
            let recheck_rows = is_interrupt_request(&item)
                || known.is_some_and(|index| is_interrupt_request(&projection.turn_items[index]));
            match known {
                Some(index) => projection.turn_items[index] = item.clone(),
                None => projection.turn_items.push(item.clone()),
            }
            if recheck_rows {
                drop_hidden_rows(projection);
            }
            if is_shown(projection, &item) {
                show(&mut projection.visible_turn_items, item);
            } else {
                hide(&mut projection.visible_turn_items, &item.id);
            }
            true
        }
        ThreadChange::Message(message) => {
            upsert(&mut projection.messages, message, |message| &message.id);
            true
        }
        ThreadChange::RuntimeRequest(request) => {
            upsert(&mut projection.runtime_requests, request, |request| {
                &request.id
            });
            true
        }
        ThreadChange::Thread(thread) => {
            projection.thread = thread;
            true
        }
        ThreadChange::ProviderSession(session) => {
            upsert(&mut projection.provider_sessions, session, |session| {
                &session.id
            });
            true
        }
        ThreadChange::ProviderSessionDetached(detached) => {
            projection
                .provider_sessions
                .retain(|session| session.id != detached.provider_session_id);
            true
        }
        ThreadChange::ProviderThread(provider_thread) => {
            // The thread moves to a provider thread once one really serves it.
            if provider_thread.app_thread_id.as_ref() == Some(&projection.thread.id)
                && !provider_thread.is_queued_placeholder()
            {
                projection.thread.active_provider_thread_id = Some(provider_thread.id.clone());
            }
            upsert(
                &mut projection.provider_threads,
                provider_thread,
                |thread| &thread.id,
            );
            true
        }
        ThreadChange::ProviderTurn {
            mut turn,
            usage_omitted,
        } => {
            let turns = &mut projection.provider_turns;
            if let Some(previous) = turns.iter_mut().find(|previous| previous.id == turn.id) {
                if usage_omitted {
                    turn.token_usage = previous.token_usage.take();
                }
                *previous = turn;
            } else {
                turns.push(turn);
            }
            true
        }
        ThreadChange::Subagent(agent) => {
            let mut agent = *agent;
            if agent.result_omitted
                && let Some(previous) = projection.subagents.iter().find(|row| row.id == agent.id)
            {
                agent.result.clone_from(&previous.result);
            }
            upsert(&mut projection.subagents, agent, |agent| &agent.id);
            true
        }
        ThreadChange::CheckpointScope(scope) => {
            upsert(&mut projection.checkpoint_scopes, scope, |scope| &scope.id);
            true
        }
        ThreadChange::Checkpoint(checkpoint) => {
            upsert(&mut projection.checkpoints, checkpoint, |checkpoint| {
                &checkpoint.id
            });
            true
        }
        ThreadChange::Other => false,
    }
}

fn is_interrupt_request(item: &TurnItem) -> bool {
    item.content == TurnItemContent::RunInterruptRequest
}

fn is_queued_input(item: &TurnItem) -> bool {
    matches!(
        item.content,
        TurnItemContent::UserMessage {
            input_intent: UserMessageInputIntent::QueuedTurn,
            ..
        }
    )
}

/// A run that started received its queued input, even if recovery cancelled it later.
fn is_held(run: &Run) -> bool {
    run.status == RunStatus::Queued
        || (run.status == RunStatus::Cancelled && run.started_at.is_none())
}

/// Whether an item of this thread belongs in the conversation.
fn is_shown(projection: &ThreadProjection, item: &TurnItem) -> bool {
    shows(
        &projection.runs,
        &projection.attempts,
        &projection.turn_items,
        item,
    )
}

fn shows(runs: &[Run], attempts: &[RunAttempt], items: &[TurnItem], item: &TurnItem) -> bool {
    let run = item
        .run_id
        .as_ref()
        .and_then(|id| runs.iter().find(|run| &run.id == id));
    if let Some(run) = run {
        if run.status == RunStatus::RolledBack {
            return false;
        }
        // A steer can return to the queue before delivery. Its item stays out of
        // the conversation until its run starts, and for good if it never does.
        if is_queued_input(item) && is_held(run) {
            return false;
        }
    }
    !is_superseded_interrupt(attempts, items, item)
}

/// Whether the item is the result of an interrupt that a steer replaced. A
/// stop-then-steer leaves a matching request and its result stays. A plain
/// steer leaves no request, and its result would only be noise.
fn is_superseded_interrupt(attempts: &[RunAttempt], items: &[TurnItem], item: &TurnItem) -> bool {
    let (TurnItemContent::RunInterruptResult, Some(run_id), Some(node_id)) =
        (&item.content, &item.run_id, &item.node_id)
    else {
        return false;
    };
    attempts.iter().any(|attempt| {
        &attempt.run_id == run_id
            && &attempt.root_node_id == node_id
            && attempt.status == RunAttemptStatus::Superseded
    }) && !items.iter().any(|candidate| {
        is_interrupt_request(candidate) && candidate.run_id.as_ref() == Some(run_id)
    })
}

/// Takes the rows a run or attempt change has hidden out of the conversation.
/// Their items stay in `turn_items`.
fn drop_hidden_rows(projection: &mut ThreadProjection) {
    let ThreadProjection {
        runs,
        attempts,
        turn_items,
        visible_turn_items,
        ..
    } = projection;
    let before = visible_turn_items.len();
    visible_turn_items.retain(|row| {
        row.visibility != TurnItemVisibility::Local || shows(runs, attempts, turn_items, &row.item)
    });
    if visible_turn_items.len() != before {
        renumber(visible_turn_items);
    }
}

/// Brings back the input of a run that has left the queue. The item's own
/// update can arrive before or after the run's.
fn restore_queued_input(projection: &mut ThreadProjection, run: &RunId) {
    let restored: Vec<TurnItem> = projection
        .turn_items
        .iter()
        .filter(|item| item.run_id.as_ref() == Some(run) && is_queued_input(item))
        .filter(|item| is_shown(projection, item))
        .cloned()
        .collect();
    for item in restored {
        show(&mut projection.visible_turn_items, item);
    }
}

/// Puts an item of this thread into the conversation, replacing its old row.
fn show(rows: &mut Vec<ProjectedTurnItem>, item: TurnItem) {
    let known = rows.iter().rposition(|row| row.source_item_id == item.id);
    if let Some(index) = known {
        let row = &mut rows[index];
        if row.visibility == TurnItemVisibility::Local
            && row.source_thread_id == item.thread_id
            && row.item.ordinal == item.ordinal
        {
            // The common case: a streamed update to a row that keeps its place.
            row.item = item;
            return;
        }
        rows.remove(index);
    }
    // The item goes before the first later local row. Upstream breaks a tie
    // between equal ordinals with a locale-aware comparison of the ids. They
    // are ASCII, so comparing them as plain text orders them the same way.
    let position = rows
        .iter()
        .position(|row| {
            row.visibility == TurnItemVisibility::Local
                && (row.item.ordinal, &row.item.id) > (item.ordinal, &item.id)
        })
        .unwrap_or(rows.len());
    rows.insert(
        position,
        ProjectedTurnItem {
            position: 0,
            visibility: TurnItemVisibility::Local,
            source_thread_id: item.thread_id.clone(),
            source_item_id: item.id.clone(),
            item,
        },
    );
    renumber(rows);
}

fn hide(rows: &mut Vec<ProjectedTurnItem>, item: &TurnItemId) {
    if let Some(index) = rows.iter().position(|row| &row.source_item_id == item) {
        rows.remove(index);
        renumber(rows);
    }
}

fn renumber(rows: &mut [ProjectedTurnItem]) {
    for (position, row) in rows.iter_mut().enumerate() {
        row.position = position as u32;
    }
}

/// Replaces the entity with the same id in place, or appends a new one.
fn upsert<T, K: PartialEq>(entities: &mut Vec<T>, entity: T, key: impl Fn(&T) -> &K) {
    match entities
        .iter()
        .position(|existing| key(existing) == key(&entity))
    {
        Some(index) => entities[index] = entity,
        None => entities.push(entity),
    }
}

#[cfg(test)]
mod tests;
