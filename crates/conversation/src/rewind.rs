//! Rewinding a thread to before one of its messages.
//!
//! Ported from `deriveAvailableRevertTurnCounts` in
//! `upstream/apps/web/src/components/ChatView.logic.ts`, `findRevertCheckpoint`
//! and `deriveRevertTurnCountByUserMessageId` in `upstream/apps/web/src/session-logic.ts`,
//! and `revertThreadCheckpoint` in
//! `upstream/packages/client-runtime/src/operations/commands.ts`.
//!
//! A rewind goes back to the checkpoint taken after a run, which a "turn
//! count" names: the run's ordinal, or 0 for the thread's start. The provider
//! must be able to go back too, so only turns it ran in the thread's current
//! provider thread are offered.

use std::collections::{BTreeSet, HashMap, HashSet};

use tern_protocol::command::Command;
use tern_protocol::ids::{CommandId, RunId, ThreadId, TurnItemId};
use tern_protocol::thread::{
    Checkpoint, CheckpointStatus, ThreadProjection, TurnItemContent, TurnItemVisibility,
    UserMessageInputIntent,
};
use uuid::Uuid;

use crate::Thread;

/// The turn counts the provider can go back to: the thread's start and the
/// runs of its current provider thread.
pub fn available_turn_counts(projection: &ThreadProjection) -> BTreeSet<u64> {
    let mut available = BTreeSet::new();
    let thread = &projection.thread;
    let Some(provider_thread) = projection
        .provider_threads
        .iter()
        .find(|row| Some(&row.id) == thread.active_provider_thread_id.as_ref())
    else {
        return available;
    };
    let instance = thread
        .model_selection
        .as_ref()
        .and_then(|selection| selection.get("instanceId"))
        .and_then(|id| id.as_str());
    if provider_thread.provider_session_id.is_none()
        || provider_thread.provider_instance_id.as_deref() != instance
    {
        return available;
    }
    available.insert(0);
    let mut latest_by_attempt = HashMap::new();
    for turn in &projection.provider_turns {
        let Some(attempt) = &turn.run_attempt_id else {
            continue;
        };
        let latest = latest_by_attempt.entry(attempt).or_insert(turn);
        if turn.ordinal > latest.ordinal {
            *latest = turn;
        }
    }
    for run in &projection.runs {
        let Some(attempt_id) = &run.active_attempt_id else {
            continue;
        };
        let turn = latest_by_attempt.get(attempt_id).copied().or_else(|| {
            let attempt = projection
                .attempts
                .iter()
                .find(|row| &row.id == attempt_id)?;
            let turn_id = attempt.provider_turn_id.as_ref()?;
            projection
                .provider_turns
                .iter()
                .find(|turn| &turn.id == turn_id)
        });
        // A ready file snapshot alone cannot bring the provider's conversation back.
        if turn.and_then(|turn| turn.provider_thread_id.as_ref()) == Some(&provider_thread.id) {
            available.insert(run.ordinal);
        }
    }
    available
}

/// The checkpoint a rewind to `turn_count` goes back to, if the thread has
/// one that is not too old. A tracked repository's own snapshots are never
/// one.
pub fn checkpoint(projection: &ThreadProjection, turn_count: u64) -> Option<&Checkpoint> {
    let repositories: HashSet<&str> = projection
        .checkpoint_scopes
        .iter()
        .filter(|scope| scope.repository_path.is_some())
        .map(|scope| scope.id.as_str())
        .collect();
    projection.checkpoints.iter().rev().find(|checkpoint| {
        !repositories.contains(checkpoint.scope_id.as_str())
            && checkpoint.status != CheckpointStatus::Stale
            && if turn_count == 0 {
                checkpoint.ordinal_within_scope == 0 && checkpoint.app_run_ordinal.is_none()
            } else {
                checkpoint.app_run_ordinal == Some(turn_count)
            }
    })
}

impl Thread {
    /// The turn count each user message can rewind to: the point just before
    /// its run, by message item. A message of the run still under way has
    /// none, and with `supported` false, as for a provider that cannot rewind,
    /// none has.
    pub fn rewind_targets(&self, supported: bool) -> HashMap<&TurnItemId, u64> {
        let mut targets = HashMap::new();
        let Some(projection) = self.projection.as_ref().filter(|_| supported) else {
            return targets;
        };
        let available = available_turn_counts(projection);
        let mut turn_count_by_run: HashMap<&RunId, u64> = HashMap::new();
        for checkpoint in &projection.checkpoints {
            if let (Some(run), Some(ordinal)) = (&checkpoint.run_id, checkpoint.app_run_ordinal)
                && checkpoint.status != CheckpointStatus::Stale
            {
                turn_count_by_run.insert(run, ordinal);
            }
        }
        let unsettled = projection
            .runs
            .iter()
            .max_by_key(|run| run.ordinal)
            .filter(|run| run.status.is_live())
            .map(|run| &run.id);
        // With older history still on the server, the first loaded run is not
        // the thread's first, so the thread start is not its target.
        let start = checkpoint(projection, 0)
            .filter(|_| !self.has_older())
            .map(|_| 0);
        let mut target_by_run: HashMap<&RunId, Option<u64>> = HashMap::new();
        let mut previous: Option<&RunId> = None;
        for row in &projection.visible_turn_items {
            // Inherited history belongs to the source thread's checkpoints.
            if row.visibility == TurnItemVisibility::Inherited {
                continue;
            }
            let item = &row.item;
            let counts = matches!(
                item.content,
                TurnItemContent::UserMessage { .. }
                    | TurnItemContent::AssistantMessage { .. }
                    | TurnItemContent::Notification { .. }
            );
            let Some(run) = item.run_id.as_ref().filter(|_| counts) else {
                continue;
            };
            if !target_by_run.contains_key(run) {
                let target = match previous {
                    None => start,
                    Some(previous) => turn_count_by_run.get(previous).copied(),
                };
                target_by_run.insert(run, target);
                previous = Some(run);
            }
            let TurnItemContent::UserMessage { input_intent, .. } = &item.content else {
                continue;
            };
            let starts_a_run = matches!(
                input_intent,
                UserMessageInputIntent::TurnStart | UserMessageInputIntent::QueuedTurn
            );
            if !starts_a_run || Some(run) == unsettled {
                continue;
            }
            if let Some(Some(target)) = target_by_run.get(run)
                && available.contains(target)
            {
                targets.insert(&item.id, *target);
            }
        }
        targets
    }
}

/// Whether a rewind to `turn_count` can put the files back too: only when
/// its snapshot is ready.
pub fn can_restore_files(projection: &ThreadProjection, turn_count: u64) -> bool {
    checkpoint(projection, turn_count)
        .is_some_and(|checkpoint| checkpoint.status == CheckpointStatus::Ready)
}

/// The command that rewinds `thread` to `turn_count`, or `None` when there is
/// no checkpoint to go back to, or its files cannot be restored as asked.
pub fn rewind(
    thread: ThreadId,
    projection: &ThreadProjection,
    turn_count: u64,
    restore_files: bool,
) -> Option<Command> {
    let checkpoint = checkpoint(projection, turn_count)?;
    // A missing or failed snapshot still pins a place in the conversation.
    if restore_files && checkpoint.status != CheckpointStatus::Ready {
        return None;
    }
    Some(Command::CheckpointRollback {
        command_id: CommandId(Uuid::new_v4().to_string()),
        thread_id: thread,
        scope_id: checkpoint.scope_id.clone(),
        checkpoint_id: checkpoint.id.clone(),
        restore_files,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tern_protocol::rpc::{ServerMessage, decode_frame};
    use tern_protocol::thread::{RunStatus, ThreadStreamItem};

    /// The recorded showcase thread: one completed run, with a checkpoint
    /// before it and one after, neither with a file snapshot.
    fn recorded_thread() -> Thread {
        let mut thread = Thread::default();
        include_str!("../../protocol/tests/fixtures/thread-stream.jsonl")
            .lines()
            .flat_map(|frame| decode_frame(frame).unwrap())
            .flat_map(|message| match message {
                ServerMessage::Chunk { values, .. } => values,
                other => panic!("expected only chunks, got {other:?}"),
            })
            .map(|value| serde_json::from_value::<ThreadStreamItem>(value).unwrap())
            .for_each(|item| {
                thread.apply(item);
            });
        thread
    }

    /// The recorded thread with a second run after the first, its message,
    /// and a checkpoint after it.
    fn with_second_run() -> Thread {
        let mut thread = recorded_thread();
        let projection = thread.projection.as_mut().unwrap();
        let mut run = projection.runs[0].clone();
        run.id = RunId("second".into());
        run.ordinal = 2;
        projection.runs.push(run);
        let mut row = projection
            .visible_turn_items
            .iter()
            .find(|row| matches!(row.item.content, TurnItemContent::UserMessage { .. }))
            .unwrap()
            .clone();
        row.item.id = TurnItemId("second-message".into());
        row.item.run_id = Some(RunId("second".into()));
        projection.visible_turn_items.push(row);
        let mut after = projection.checkpoints[1].clone();
        after.id = "after-second".into();
        after.run_id = Some(RunId("second".into()));
        after.app_run_ordinal = Some(2);
        projection.checkpoints.push(after);
        thread
    }

    fn first_message(thread: &Thread) -> &TurnItemId {
        &thread.projection.as_ref().unwrap().visible_turn_items[0]
            .item
            .id
    }

    #[test]
    fn the_first_message_rewinds_to_the_threads_start() {
        let thread = recorded_thread();
        let targets = thread.rewind_targets(true);
        assert_eq!(targets.len(), 1);
        assert_eq!(targets.get(first_message(&thread)), Some(&0));
        assert!(thread.rewind_targets(false).is_empty());
    }

    /// `thread` as a bounded snapshot with older history on the server.
    fn with_older_history(thread: Thread) -> Thread {
        let mut bounded = Thread::default();
        bounded.apply(ThreadStreamItem::Snapshot {
            snapshot_sequence: thread.sequence,
            projection: Box::new(thread.projection.unwrap()),
            history_cursor: Some("older".into()),
            has_more_history: true,
            questions: None,
        });
        bounded
    }

    #[test]
    fn the_first_loaded_message_of_a_longer_thread_does_not_rewind_to_its_start() {
        let thread = with_older_history(with_second_run());
        let targets = thread.rewind_targets(true);
        assert_eq!(targets.get(first_message(&thread)), None);
        // The run before a later message is loaded, so it still rewinds.
        assert_eq!(targets.get(&TurnItemId("second-message".into())), Some(&1));
    }

    #[test]
    fn a_later_message_rewinds_to_the_end_of_the_run_before_it() {
        let thread = with_second_run();
        let targets = thread.rewind_targets(true);
        assert_eq!(targets.get(&TurnItemId("second-message".into())), Some(&1));
    }

    #[test]
    fn a_message_of_the_run_under_way_cannot_rewind() {
        let mut thread = with_second_run();
        let projection = thread.projection.as_mut().unwrap();
        projection.runs.last_mut().unwrap().status = RunStatus::Running;
        let targets = thread.rewind_targets(true);
        assert_eq!(targets.get(&TurnItemId("second-message".into())), None);
        assert!(targets.contains_key(first_message(&thread)));
    }

    #[test]
    fn a_provider_the_thread_left_cannot_go_back() {
        let mut thread = recorded_thread();
        let projection = thread.projection.as_mut().unwrap();
        projection.thread.model_selection = Some(serde_json::json!({ "instanceId": "codex" }));
        assert!(available_turn_counts(projection).is_empty());
        assert!(thread.rewind_targets(true).is_empty());
    }

    #[test]
    fn without_a_file_snapshot_only_the_conversation_rewinds() {
        let thread = recorded_thread();
        let projection = thread.projection.as_ref().unwrap();
        let id = ThreadId("thread".into());
        assert!(!can_restore_files(projection, 0));
        assert_eq!(rewind(id.clone(), projection, 0, true), None);
        let Some(Command::CheckpointRollback {
            checkpoint_id,
            restore_files,
            ..
        }) = rewind(id.clone(), projection, 0, false)
        else {
            panic!("expected a rollback");
        };
        assert_eq!(checkpoint_id, projection.checkpoints[0].id);
        assert!(!restore_files);
        // Nothing was snapshotted after a run that does not exist.
        assert_eq!(rewind(id, projection, 7, false), None);
    }

    #[test]
    fn a_ready_snapshot_restores_files_and_a_stale_one_is_too_old() {
        let mut thread = recorded_thread();
        let projection = thread.projection.as_mut().unwrap();
        projection.checkpoints[0].status = CheckpointStatus::Ready;
        assert!(can_restore_files(projection, 0));
        assert!(rewind(ThreadId("t".into()), projection, 0, true).is_some());
        projection.checkpoints[0].status = CheckpointStatus::Stale;
        assert_eq!(checkpoint(projection, 0), None);
    }

    #[test]
    fn a_repositorys_own_snapshot_is_never_the_target() {
        let mut thread = recorded_thread();
        let projection = thread.projection.as_mut().unwrap();
        let scope = projection.checkpoints[0].scope_id.clone();
        projection
            .checkpoint_scopes
            .iter_mut()
            .filter(|row| row.id == scope)
            .for_each(|row| row.repository_path = Some("/repo".into()));
        assert_eq!(checkpoint(projection, 0), None);
    }
}
