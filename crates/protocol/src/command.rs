//! Commands a client dispatches to change a thread.
//!
//! Ported from `OrchestrationV2Command` in
//! `upstream/packages/contracts/src/orchestrationV2.ts`. Only the commands and
//! fields tern sends are here.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::ids::{CommandId, MessageId, NodeId, ProjectId, RunId, RuntimeRequestId, ThreadId};
use crate::shell::ModelSelection;
use crate::thread::ApprovalDecision;

/// Takes a [`Command`] and returns a [`DispatchResult`].
pub const DISPATCH_COMMAND: &str = "orchestration.dispatchCommand";

/// Why the server refuses a change to a thread, such as its model or runtime
/// mode, that would end the background work its session runs. In upstream's
/// words, and here so the app can say it in the user's language.
pub const BACKGROUND_WORK_REFUSAL: &str = "The current session is still running background agents or commands, and this change would end them. Wait for them to finish, or press Stop, then try again.";

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type")]
pub enum Command {
    /// Sends a user message to a thread.
    #[serde(rename = "message.dispatch", rename_all = "camelCase")]
    MessageDispatch {
        /// The server applies a command once, so sending the same id again,
        /// after a dropped connection, is safe.
        command_id: CommandId,
        thread_id: ThreadId,
        message_id: MessageId,
        text: String,
        /// Attachments already uploaded, as
        /// [`image_attachment`](crate::attachments::image_attachment) and
        /// [`file_attachment`](crate::attachments::file_attachment) describe them.
        attachments: Vec<Value>,
        /// What the text's context links, such as an image's chip, refer to.
        #[serde(skip_serializing_if = "Option::is_none")]
        context: Option<MessageContext>,
        created_by: CreatedBy,
        creation_source: CreationSource,
        dispatch_mode: DispatchMode,
        /// How a message that starts at once is delivered into a run under
        /// way. A queued message has none.
        #[serde(skip_serializing_if = "Option::is_none")]
        delivery_intent: Option<DeliveryIntent>,
        /// Resumes this run, which was interrupted or stopped by a usage
        /// limit, as upstream's Resume does. The server sends its own prompt
        /// in place of `text`.
        #[serde(skip_serializing_if = "Option::is_none")]
        manual_continuation_of_run_id: Option<RunId>,
        /// Continues this run, which a server restart cancelled, as the
        /// server's own continuation does. The server checks the run may
        /// still be continued; tern's own server also writes the text.
        #[serde(skip_serializing_if = "Option::is_none")]
        restart_continuation_of_run_id: Option<RunId>,
        /// Shows the message as this notice instead of the user's words.
        #[serde(skip_serializing_if = "Option::is_none")]
        notification: Option<Notification>,
    },
    /// Renames a thread.
    #[serde(rename = "thread.metadata.update", rename_all = "camelCase")]
    ThreadRename {
        command_id: CommandId,
        thread_id: ThreadId,
        title: String,
    },
    /// Asks the server for a new title that fits the conversation.
    #[serde(rename = "thread.metadata.update", rename_all = "camelCase")]
    ThreadRegenerateTitle {
        command_id: CommandId,
        thread_id: ThreadId,
        /// Always true.
        regenerate_title: bool,
    },
    /// Moves a thread out of the thread list, to the archive.
    #[serde(rename = "thread.archive", rename_all = "camelCase")]
    ThreadArchive {
        command_id: CommandId,
        thread_id: ThreadId,
    },
    /// Pins a thread above the project lists.
    #[serde(rename = "thread.pin", rename_all = "camelCase")]
    ThreadPin {
        command_id: CommandId,
        thread_id: ThreadId,
        /// Where the thread goes in the pinned list; without one it goes
        /// below every pinned thread that has one.
        #[serde(skip_serializing_if = "Option::is_none")]
        order_key: Option<String>,
    },
    #[serde(rename = "thread.pin.reorder", rename_all = "camelCase")]
    ThreadPinReorder {
        command_id: CommandId,
        thread_id: ThreadId,
        order_key: String,
    },
    /// Moves a thread to `order_key` in the active list.
    #[serde(rename = "thread.active.reorder", rename_all = "camelCase")]
    ThreadActiveReorder {
        command_id: CommandId,
        thread_id: ThreadId,
        order_key: String,
    },
    #[serde(rename = "thread.unpin", rename_all = "camelCase")]
    ThreadUnpin {
        command_id: CommandId,
        thread_id: ThreadId,
    },
    /// Records that the user saw the thread as of `visited_at`.
    #[serde(rename = "thread.visit", rename_all = "camelCase")]
    ThreadVisit {
        command_id: CommandId,
        thread_id: ThreadId,
        visited_at: String,
        /// The user opened the thread, as opposed to new activity on an open one.
        #[serde(skip_serializing_if = "std::ops::Not::not")]
        opened: bool,
        /// The palette query that picked the thread, when it opened from
        /// search, so the server ranks it first for that query next time.
        #[serde(skip_serializing_if = "Option::is_none")]
        search_query: Option<String>,
    },
    #[serde(rename = "thread.mark-unread", rename_all = "camelCase")]
    ThreadMarkUnread {
        command_id: CommandId,
        thread_id: ThreadId,
    },
    /// Moves an archived thread back into the thread list.
    #[serde(rename = "thread.unarchive", rename_all = "camelCase")]
    ThreadUnarchive {
        command_id: CommandId,
        thread_id: ThreadId,
    },
    #[serde(rename = "thread.delete", rename_all = "camelCase")]
    ThreadDelete {
        command_id: CommandId,
        thread_id: ThreadId,
        /// Deletes only a thread no message was ever sent to, as closing a
        /// side chat that never ran does.
        #[serde(skip_serializing_if = "std::ops::Not::not")]
        only_if_unused: bool,
    },
    /// Moves a thread to another model, of the same provider or another one.
    #[serde(rename = "thread.model-selection.set", rename_all = "camelCase")]
    ThreadModelSet {
        command_id: CommandId,
        thread_id: ThreadId,
        model_selection: ModelSelection,
    },
    /// Sets how freely the agent may act, such as `approval-required`.
    #[serde(rename = "thread.runtime-mode.set", rename_all = "camelCase")]
    ThreadRuntimeModeSet {
        command_id: CommandId,
        thread_id: ThreadId,
        runtime_mode: String,
    },
    /// Switches between `default` and `plan`.
    #[serde(rename = "thread.interaction-mode.set", rename_all = "camelCase")]
    ThreadInteractionModeSet {
        command_id: CommandId,
        thread_id: ThreadId,
        interaction_mode: String,
    },
    /// Stops every run of a thread, and the tasks it delegated.
    #[serde(rename = "thread.stop", rename_all = "camelCase")]
    ThreadStop {
        command_id: CommandId,
        thread_id: ThreadId,
    },
    /// Stops one native task in the run that started it.
    #[serde(rename = "subagent.stop", rename_all = "camelCase")]
    SubagentStop {
        command_id: CommandId,
        thread_id: ThreadId,
        run_id: RunId,
        subagent_id: NodeId,
    },
    /// Starts a subagent of a thread as the user does, not its agent: a
    /// child thread on the model and modes given, which takes `text` as its
    /// first message. Its end wakes no agent of the parent. The server names
    /// the child thread after the command ([`started_subagent_thread`]).
    #[serde(rename = "subagent.start", rename_all = "camelCase")]
    SubagentStart {
        command_id: CommandId,
        parent_thread_id: ThreadId,
        model_selection: ModelSelection,
        runtime_mode: String,
        interaction_mode: String,
        text: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        created_by: CreatedBy,
        creation_source: CreationSource,
    },
    /// Starts a new thread that carries the source thread's conversation up
    /// to a point.
    #[serde(rename = "thread.fork", rename_all = "camelCase")]
    ThreadFork {
        command_id: CommandId,
        created_by: CreatedBy,
        creation_source: CreationSource,
        source_thread_id: ThreadId,
        /// The new thread's id, chosen by the client.
        target_thread_id: ThreadId,
        source_point: ForkPoint,
        #[serde(skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        /// Makes the new thread a side chat: kept out of thread lists and
        /// shown beside the source thread.
        #[serde(skip_serializing_if = "std::ops::Not::not")]
        side_chat: bool,
    },
    /// Marks a thread done for now. A new message makes it active again.
    #[serde(rename = "thread.settle", rename_all = "camelCase")]
    ThreadSettle {
        command_id: CommandId,
        thread_id: ThreadId,
    },
    /// Brings a settled thread back.
    #[serde(rename = "thread.unsettle", rename_all = "camelCase")]
    ThreadUnsettle {
        command_id: CommandId,
        thread_id: ThreadId,
        reason: UnsettleReason,
        /// Undoing a settle puts back the active anchor it cleared, `None`
        /// inside for none, instead of moving the thread to the top.
        #[serde(skip_serializing_if = "Option::is_none")]
        restore_unsettled_at: Option<Option<String>>,
    },
    /// Hides a thread until `snoozed_until`, or until it needs the user.
    #[serde(rename = "thread.snooze", rename_all = "camelCase")]
    ThreadSnooze {
        command_id: CommandId,
        thread_id: ThreadId,
        snoozed_until: String,
    },
    /// Changes what happens to a thread once the usage limit that stopped
    /// its run resets. Upstream's command takes more of a thread's metadata;
    /// tern sends only this.
    #[serde(rename = "thread.metadata.update", rename_all = "camelCase")]
    ThreadMetadataUpdate {
        command_id: CommandId,
        thread_id: ThreadId,
        limit_recovery: LimitRecoveryUpdate,
    },
    /// Wakes a snoozed thread early.
    #[serde(rename = "thread.unsnooze", rename_all = "camelCase")]
    ThreadUnsnooze {
        command_id: CommandId,
        thread_id: ThreadId,
        reason: UnsettleReason,
    },
    /// Lets a queue held after a stop go on.
    #[serde(rename = "queue.resume", rename_all = "camelCase")]
    QueueResume {
        command_id: CommandId,
        thread_id: ThreadId,
    },
    /// Starts the run of one queued message now, while no run is under way,
    /// as after a stop held the queue.
    #[serde(rename = "queued-run.start", rename_all = "camelCase")]
    QueuedRunStart {
        command_id: CommandId,
        thread_id: ThreadId,
        run_id: RunId,
    },
    /// Changes the text of a message waiting in the queue. Its attachments
    /// stay as they are.
    #[serde(rename = "queued-run.edit", rename_all = "camelCase")]
    QueuedRunEdit {
        command_id: CommandId,
        thread_id: ThreadId,
        run_id: RunId,
        text: String,
    },
    /// Sends a queued message into the run under way, instead of after it.
    #[serde(rename = "queued-message.promote-to-steer", rename_all = "camelCase")]
    QueuedMessagePromoteToSteer {
        command_id: CommandId,
        thread_id: ThreadId,
        queued_run_id: RunId,
        target_run_id: RunId,
    },
    /// Drops a message waiting in the queue, with the run it would start.
    #[serde(rename = "queued-run.cancel", rename_all = "camelCase")]
    QueuedRunCancel {
        command_id: CommandId,
        thread_id: ThreadId,
        run_id: RunId,
    },
    /// Rewinds a thread to a checkpoint: its later runs leave the
    /// conversation, and with `restore_files`, its files go back too.
    #[serde(rename = "checkpoint.rollback", rename_all = "camelCase")]
    CheckpointRollback {
        command_id: CommandId,
        thread_id: ThreadId,
        scope_id: String,
        checkpoint_id: String,
        restore_files: bool,
    },
    /// Answers an approval with a decision, or questions with answers.
    #[serde(rename = "runtime-request.respond", rename_all = "camelCase")]
    RuntimeRequestRespond {
        command_id: CommandId,
        thread_id: ThreadId,
        request_id: RuntimeRequestId,
        #[serde(skip_serializing_if = "Option::is_none")]
        decision: Option<ApprovalDecision>,
        /// Keyed by question id. A skipped optional question has no entry.
        #[serde(skip_serializing_if = "Option::is_none")]
        answers: Option<BTreeMap<String, UserInputAnswer>>,
        /// The files attached to the answers, keyed by question id, as the
        /// server stored them.
        #[serde(skip_serializing_if = "Option::is_none")]
        attachments_by_question_id: Option<BTreeMap<String, Vec<Value>>>,
    },
}

impl Command {
    /// The id the server's answer to it is known by.
    pub fn id(&self) -> &CommandId {
        match self {
            Self::MessageDispatch { command_id, .. }
            | Self::ThreadRename { command_id, .. }
            | Self::ThreadRegenerateTitle { command_id, .. }
            | Self::ThreadArchive { command_id, .. }
            | Self::ThreadPin { command_id, .. }
            | Self::ThreadPinReorder { command_id, .. }
            | Self::ThreadActiveReorder { command_id, .. }
            | Self::ThreadUnpin { command_id, .. }
            | Self::ThreadVisit { command_id, .. }
            | Self::ThreadMarkUnread { command_id, .. }
            | Self::ThreadUnarchive { command_id, .. }
            | Self::ThreadDelete { command_id, .. }
            | Self::ThreadModelSet { command_id, .. }
            | Self::ThreadRuntimeModeSet { command_id, .. }
            | Self::ThreadInteractionModeSet { command_id, .. }
            | Self::ThreadStop { command_id, .. }
            | Self::SubagentStop { command_id, .. }
            | Self::SubagentStart { command_id, .. }
            | Self::ThreadFork { command_id, .. }
            | Self::ThreadSettle { command_id, .. }
            | Self::ThreadUnsettle { command_id, .. }
            | Self::ThreadSnooze { command_id, .. }
            | Self::ThreadMetadataUpdate { command_id, .. }
            | Self::ThreadUnsnooze { command_id, .. }
            | Self::QueueResume { command_id, .. }
            | Self::QueuedRunStart { command_id, .. }
            | Self::QueuedRunEdit { command_id, .. }
            | Self::QueuedMessagePromoteToSteer { command_id, .. }
            | Self::QueuedRunCancel { command_id, .. }
            | Self::CheckpointRollback { command_id, .. }
            | Self::RuntimeRequestRespond { command_id, .. } => command_id,
        }
    }
}

/// Who brought a thread back from Settled, or woke it from a snooze.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum UnsettleReason {
    User,
}

/// Where a fork takes the conversation up to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ForkPoint {
    /// The end of a run.
    #[serde(rename_all = "camelCase")]
    Run { run_id: RunId },
    /// The latest point the conversation stood still at, which a side chat
    /// starts from even while a run is under way.
    LatestStable,
}

/// The answer to one question.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum UserInputAnswer {
    One(String),
    /// For a question that takes several choices. Empty means "none of these".
    Many(Vec<String>),
}

/// The thread a `subagent.start` with `command` makes, as the server names
/// a delegated task's thread: its prefix, then the command id. tern's
/// command ids are UUIDs, which need no escaping.
pub fn started_subagent_thread(command: &CommandId) -> ThreadId {
    ThreadId(format!("thread:delegated-task:{}", command.0))
}

/// The first message of the subagent a `subagent.start` with `command`
/// makes, as the server names a delegated task's: so the message shows at
/// once and the server's copy takes its place.
pub fn started_subagent_message(command: &CommandId) -> MessageId {
    MessageId(format!("message:delegated-task:{}", command.0))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CreatedBy {
    User,
}

/// The surface a command came from. tern reports itself as the web client,
/// the one it was ported from, until upstream has a value for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CreationSource {
    Web,
}

/// A notice a message shows in place of its text, such as a run continued
/// after a restart.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Notification {
    pub source: NotificationSource,
    pub outcome: NotificationOutcome,
    pub summary: String,
    /// The message's text, shown when the notice opens.
    pub detail: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum NotificationSource {
    System,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NotificationOutcome {
    Updated,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DispatchMode {
    StartImmediately,
    /// Waits for the run under way and starts after it.
    QueueAfterActive,
}

/// With [`DispatchMode::StartImmediately`], how the server delivers a message
/// that arrives while a run is under way.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryIntent {
    /// Steer the run, or queue the message after it, whichever the provider
    /// supports at that moment.
    Auto,
    /// Join the run under way.
    Steer,
}

/// What the cause of a refused launch is named when the project's folder is not
/// there, so no worktree can be made from it. The error names the project.
pub const LAUNCH_FOLDER_MISSING: &str = "ThreadLaunchFolderMissingError";

/// Creates a thread and sends its first message. Takes a [`LaunchThread`] and
/// returns a [`LaunchResult`].
pub const LAUNCH_THREAD: &str = "orchestration.launchThread";

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LaunchThread {
    pub command_id: CommandId,
    pub creation_source: CreationSource,
    pub thread_id: ThreadId,
    pub project_id: ProjectId,
    pub title: String,
    /// Let the server name the thread from the first message, in place of `title`.
    pub generate_title: bool,
    pub model_selection: ModelSelection,
    pub runtime_mode: String,
    pub interaction_mode: String,
    pub workspace_strategy: WorkspaceStrategy,
    pub initial_message: InitialMessage,
}

/// Where the thread works.
///
/// Ported from `OrchestrationV2ThreadLaunchWorkspaceStrategy` in
/// `upstream/packages/contracts/src/orchestrationV2.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(
    tag = "type",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum WorkspaceStrategy {
    /// In the project's own folder, on the branch checked out there.
    Root {
        #[serde(skip_serializing_if = "Option::is_none")]
        branch: Option<String>,
    },
    /// In a worktree another thread made.
    ExistingWorktree {
        worktree_path: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        branch: Option<String>,
    },
    /// In a new worktree the server makes from `base_ref`, on a new branch
    /// it names unless `branch` does.
    Worktree {
        base_ref: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        branch: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InitialMessage {
    pub message_id: MessageId,
    pub text: String,
    /// Attachments the server already stored.
    pub attachments: Vec<Value>,
    /// What the text's context links, such as `[title](tern-context://v1/thread/…)`,
    /// refer to.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context: Option<MessageContext>,
}

/// The records a message's context links name.
///
/// Ported from `OrchestrationMessageContext` in
/// `upstream/packages/contracts/src/composerContext.ts`. Read back, a record
/// of a kind tern does not know, or one it cannot read, is left out, as
/// upstream drops what it cannot decode.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageContext {
    /// Always 1.
    pub version: u8,
    #[serde(deserialize_with = "known_records")]
    pub records: Vec<ContextRecord>,
}

/// The records of `deserializer` tern can read, in order.
fn known_records<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<ContextRecord>, D::Error> {
    Ok(Vec::<Value>::deserialize(deserializer)?
        .into_iter()
        .filter_map(|record| serde_json::from_value(record).ok())
        .collect())
}

/// A message's context, when it has one tern can read. A context it cannot
/// read leaves the message without one, not unread.
pub(crate) fn readable_context<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<MessageContext>, D::Error> {
    Ok(Option::<Value>::deserialize(deserializer)?
        .and_then(|context| serde_json::from_value(context).ok()))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ContextRecord {
    /// A thread the agent reads as reference material.
    #[serde(rename_all = "camelCase")]
    Thread {
        version: u8,
        context_id: String,
        label: String,
        environment_id: String,
        thread_id: ThreadId,
        title: String,
    },
    /// An image the message carries, which its chip in the text stands for.
    #[serde(rename_all = "camelCase")]
    Image {
        version: u8,
        context_id: String,
        label: String,
        /// The id of the stored attachment.
        attachment_id: String,
        name: String,
        mime_type: String,
        size_bytes: u64,
    },
    /// A file the message carries, which its chip in the text stands for.
    #[serde(rename_all = "camelCase")]
    File {
        version: u8,
        context_id: String,
        label: String,
        attachment_id: String,
        name: String,
        mime_type: String,
        size_bytes: u64,
    },
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LaunchResult {
    pub thread_id: ThreadId,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub struct DispatchResult {
    /// The sequence of the last event the command produced.
    pub sequence: u64,
}

/// A change to what happens once the usage limit that stopped `run_id`
/// resets. It sets one of the two at a time.
///
/// Ported from `OrchestrationV2LimitRecoveryUpdate` in
/// `upstream/packages/contracts/src/orchestrationV2.ts`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LimitRecoveryUpdate {
    pub run_id: RunId,
    pub reset_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_resume: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snooze: Option<bool>,
}
