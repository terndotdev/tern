//! One thread in full: its runs and the turn items that make up its conversation.
//!
//! Ported from `OrchestrationV2Thread*` and `OrchestrationV2TurnItem` in
//! `upstream/packages/contracts/src/orchestrationV2.ts`. The structs keep only
//! the fields tern reads. serde ignores the rest, so a newer server that adds
//! fields still decodes.

use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

use crate::ids::{
    MessageId, NodeId, ProviderSessionId, ProviderThreadId, RunAttemptId, RunId, RuntimeRequestId,
    ScheduledTaskId, ThreadId, TurnItemId,
};
pub use questions::{QuestionAttachment, ThreadQuestion};
pub use subagents::{NativeTaskRef, Subagent, SubagentOrigin, SubagentStatus};

mod questions;
mod subagents;

/// Takes a [`SubscribeThreadInput`] and streams [`ThreadStreamItem`]s: a snapshot
/// first, then one item per change.
pub const SUBSCRIBE_THREAD: &str = "orchestration.subscribeThread";

/// Takes a [`GetTurnItemInput`] and returns a [`GetTurnItemResult`]: one turn
/// item whole, with the bodies the stream leaves out.
pub const GET_TURN_ITEM: &str = "orchestration.getTurnItem";

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GetTurnItemInput {
    pub thread_id: ThreadId,
    pub item_id: TurnItemId,
}

/// Takes a [`SubscribeCommandOutputInput`] and streams [`CommandOutputFrame`]s
/// of a running command's output, until it ends.
pub const SUBSCRIBE_COMMAND_OUTPUT: &str = "orchestration.subscribeCommandOutput";

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscribeCommandOutputInput {
    pub thread_id: ThreadId,
    pub item_id: TurnItemId,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct CommandOutputFrame {
    pub kind: OutputFrameKind,
    pub text: String,
    /// Earlier output was dropped to keep the tail bounded.
    pub truncated: bool,
    /// `false` on the last frame.
    pub running: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutputFrameKind {
    /// The text replaces what came before.
    Replace,
    /// The text follows what came before.
    Append,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct GetTurnItemResult {
    /// `None` when the item is gone.
    pub item: Option<TurnItem>,
}

/// The other `accept*` flags of the upstream input are left out on purpose.
/// Each one opts in to a smaller encoding the client then has to undo, and
/// without them the server sends plain ids and whole bodies.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscribeThreadInput {
    pub thread_id: ThreadId,
    /// Resume after this sequence instead of starting from a fresh snapshot.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after_sequence: Option<u64>,
    /// Ask for a [`ThreadStreamItem::Synchronized`] once the client has caught up.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_completion_marker: Option<bool>,
    /// Take a snapshot of the recent part of the conversation only, with a
    /// cursor to read older pages from [`THREAD_HISTORY_PATH`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accept_bounded_snapshot: Option<bool>,
    /// Take the thread's questions with a snapshot, those before its rows too.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accept_questions: Option<bool>,
}

/// The HTTP route, under `/api/orchestration/threads/{threadId}`, that returns
/// a [`ThreadHistoryPage`]: the page of the conversation before the `cursor`
/// query parameter.
pub const THREAD_HISTORY_PATH: &str = "history";

/// The header every orchestration HTTP request names its protocol in.
pub const ORCHESTRATION_PROTOCOL_HEADER: &str = "x-tern-orchestration-protocol";
/// The name that header had before, which servers from before #910 read.
pub const FORMER_ORCHESTRATION_PROTOCOL_HEADER: &str = "x-t3-orchestration-protocol";

/// Rows of the conversation before a cursor, oldest first.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadHistoryPage {
    pub items: Vec<ProjectedTurnItem>,
    /// Where the page before this one starts.
    pub next_cursor: Option<String>,
    pub has_more_history: bool,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ThreadStreamItem {
    /// Replaces everything the client holds about the thread.
    #[serde(rename_all = "camelCase")]
    Snapshot {
        /// Pass as `after_sequence` to resume from this snapshot.
        snapshot_sequence: u64,
        /// Boxed because a projection is far larger than the other items.
        projection: Box<ThreadProjection>,
        /// For a bounded snapshot, where the page before its rows starts.
        #[serde(default)]
        history_cursor: Option<String>,
        /// For a bounded snapshot, whether the conversation has older rows
        /// than it holds.
        #[serde(default)]
        has_more_history: bool,
        /// Every question of the thread, the oldest first, with those among
        /// the snapshot's rows. A server that has no list, or could not read
        /// it, sends none.
        #[serde(default)]
        questions: Option<Vec<ThreadQuestion>>,
    },
    /// One change. The server merges changes that land within 50 ms of each
    /// other into one frame, but each still has its own sequence.
    /// Boxed because some changes, such as a run, are far larger than the
    /// other items.
    Event {
        sequence: u64,
        event: Box<ThreadEvent>,
    },
    /// The client now holds everything up to the moment it subscribed.
    Synchronized,
    /// An item kind this client does not know. Newer servers may add some.
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ThreadEvent {
    pub thread_id: ThreadId,
    pub change: ThreadChange,
}

/// What an event changed. Applying one replaces the entity with the same id,
/// keeping fields the event leaves out as documented below.
#[derive(Debug, Clone, PartialEq)]
pub enum ThreadChange {
    /// `run.created` and `run.updated`.
    Run(Run),
    /// `run-attempt.created` and `run-attempt.updated`.
    RunAttempt(RunAttempt),
    /// `turn-item.updated`. Boxed because an item is far larger than the
    /// other entities.
    TurnItem(Box<TurnItem>),
    /// `runtime-request.updated`.
    RuntimeRequest(RuntimeRequest),
    /// `message.updated`.
    Message(ConversationMessage),
    /// `thread.metadata-updated`.
    Thread(AppThread),
    /// `provider-session.attached` and `provider-session.updated`.
    ProviderSession(ProviderSession),
    /// `provider-session.detached`.
    ProviderSessionDetached(ProviderSessionDetached),
    /// `provider-thread.updated`.
    ProviderThread(ProviderThread),
    /// `provider-turn.updated`.
    ProviderTurn {
        turn: ProviderTurn,
        /// An omitted report leaves the turn's usage in place. Explicit `null` clears it.
        usage_omitted: bool,
    },
    /// `subagent.updated`.
    Subagent(Box<Subagent>),
    /// `checkpoint-scope.created`.
    CheckpointScope(CheckpointScope),
    /// `checkpoint.captured`.
    Checkpoint(Checkpoint),
    /// An event tern does not act on, or one a newer server added.
    Other,
}

impl<'de> Deserialize<'de> for ThreadEvent {
    // Written by hand because serde's `other` variant rejects a payload, and an
    // event tern skips still carries one.
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Raw {
            thread_id: ThreadId,
            r#type: String,
            #[serde(default)]
            payload: Value,
        }
        fn entity<T: DeserializeOwned, E: serde::de::Error>(payload: Value) -> Result<T, E> {
            serde_json::from_value(payload).map_err(E::custom)
        }

        let raw = Raw::deserialize(deserializer)?;
        let change = match raw.r#type.as_str() {
            "run.created" | "run.updated" => ThreadChange::Run(entity(raw.payload)?),
            "run-attempt.created" | "run-attempt.updated" => {
                ThreadChange::RunAttempt(entity(raw.payload)?)
            }
            "turn-item.updated" => ThreadChange::TurnItem(entity(raw.payload)?),
            "runtime-request.updated" => ThreadChange::RuntimeRequest(entity(raw.payload)?),
            "message.updated" => ThreadChange::Message(entity(raw.payload)?),
            "thread.metadata-updated" => ThreadChange::Thread(entity(raw.payload)?),
            "provider-session.attached" | "provider-session.updated" => {
                ThreadChange::ProviderSession(entity(raw.payload)?)
            }
            "provider-session.detached" => {
                ThreadChange::ProviderSessionDetached(entity(raw.payload)?)
            }
            "provider-thread.updated" => ThreadChange::ProviderThread(entity(raw.payload)?),
            "provider-turn.updated" => ThreadChange::ProviderTurn {
                usage_omitted: raw.payload.get("tokenUsage").is_none(),
                turn: entity(raw.payload)?,
            },
            "subagent.updated" => ThreadChange::Subagent(entity(raw.payload)?),
            "checkpoint-scope.created" => ThreadChange::CheckpointScope(entity(raw.payload)?),
            "checkpoint.captured" => ThreadChange::Checkpoint(entity(raw.payload)?),
            _ => ThreadChange::Other,
        };
        Ok(Self {
            thread_id: raw.thread_id,
            change,
        })
    }
}

/// Streams the provider's guess at the user's next prompt for a thread: a
/// [`PromptSuggestion`], or `null` when there is none. Takes a
/// [`SubscribePromptSuggestionInput`].
pub const SUBSCRIBE_PROMPT_SUGGESTION: &str = "orchestration.subscribePromptSuggestion";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscribePromptSuggestionInput {
    pub thread_id: ThreadId,
}

/// The prompt the provider guesses the user will send after `run`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PromptSuggestion {
    pub run_id: RunId,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadProjection {
    pub thread: AppThread,
    pub runs: Vec<Run>,
    pub attempts: Vec<RunAttempt>,
    /// What the provider asked the user, answered or not.
    pub runtime_requests: Vec<RuntimeRequest>,
    /// The messages of the thread, including input that waits in the queue
    /// before its run, and so its turn item, exists.
    pub messages: Vec<ConversationMessage>,
    /// Every item of this thread the client holds, shown or not.
    pub turn_items: Vec<TurnItem>,
    /// The conversation in display order. It can also hold items inherited
    /// from the thread this one was forked from.
    pub visible_turn_items: Vec<ProjectedTurnItem>,
    /// The provider sessions the thread ran in, with what they can do.
    #[serde(default)]
    pub provider_sessions: Vec<ProviderSession>,
    /// The provider's own threads behind this one.
    #[serde(default)]
    pub provider_threads: Vec<ProviderThread>,
    /// The provider's own turns behind the runs.
    #[serde(default)]
    pub provider_turns: Vec<ProviderTurn>,
    /// Work started by this thread, including agents omitted from the shell.
    #[serde(default)]
    pub subagents: Vec<Subagent>,
    /// Where the thread's work was snapshotted, which a rewind returns to.
    #[serde(default)]
    pub checkpoints: Vec<Checkpoint>,
    #[serde(default)]
    pub checkpoint_scopes: Vec<CheckpointScope>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Checkpoint {
    pub id: String,
    pub scope_id: String,
    #[serde(default)]
    pub run_id: Option<RunId>,
    pub ordinal_within_scope: u64,
    /// The run ordinal the snapshot was taken after; `None` for the
    /// snapshot taken before the first run.
    #[serde(default)]
    pub app_run_ordinal: Option<u64>,
    pub status: CheckpointStatus,
    /// The files the run changed. Only a prefix when `files_total` is set.
    #[serde(default)]
    pub files: Vec<CheckpointFile>,
    /// The totals over every changed file, sent when `files` is cut short.
    #[serde(default)]
    pub files_total: Option<CheckpointFileTotals>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckpointFile {
    /// As Git prints it, relative to the scope's folder.
    pub path: String,
    pub additions: u64,
    pub deletions: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckpointFileTotals {
    pub count: u64,
    pub additions: u64,
    pub deletions: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckpointStatus {
    /// The files were snapshotted, so a rewind can restore them.
    Ready,
    /// There is no file snapshot, as outside a Git repository, but the point
    /// in the conversation holds.
    Missing,
    Error,
    /// Too old to rewind to.
    Stale,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckpointScope {
    pub id: String,
    /// Set for a tracked repository's own scope, whose snapshots are never a
    /// rewind target of the thread.
    #[serde(default)]
    pub repository_path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppThread {
    pub id: ThreadId,
    /// The provider thread new runs go to, once there is one.
    #[serde(default)]
    pub active_provider_thread_id: Option<ProviderThreadId>,
    /// The provider instance and model the thread runs on.
    #[serde(default)]
    pub model_selection: Option<serde_json::Value>,
    #[serde(default)]
    pub archived_at: Option<String>,
    #[serde(default)]
    pub deleted_at: Option<String>,
    /// The provider instance new runs go to.
    #[serde(default)]
    pub provider_instance_id: Option<String>,
    /// `settled` while the user has settled the thread.
    #[serde(default)]
    pub settled_override: Option<String>,
    /// ISO 8601: when a snoozed thread wakes.
    #[serde(default)]
    pub snoozed_until: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderSession {
    pub id: ProviderSessionId,
    /// Such as `ready`, `stopped` or `error`.
    pub status: String,
    pub capabilities: ProviderCapabilities,
    /// ISO 8601: since when the agent has not answered the turn under way. `None` while it
    /// answers, and from a server that does not say.
    #[serde(default)]
    pub silent_since: Option<String>,
}

/// What a provider can do. Only the parts tern acts on are here.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct ProviderCapabilities {
    #[serde(default)]
    pub turns: TurnCapabilities,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnCapabilities {
    /// New input can join a turn while it runs.
    #[serde(default)]
    pub supports_active_steering: bool,
    #[serde(default)]
    pub supports_interrupt: bool,
    /// New input can join by interrupting the turn and starting it again.
    #[serde(default)]
    pub supports_steering_by_interrupt_restart: bool,
    /// A steer leaves an automatic compaction running.
    #[serde(default)]
    pub active_steering_during_compaction: bool,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderThread {
    pub id: ProviderThreadId,
    #[serde(default)]
    pub provider_instance_id: Option<String>,
    #[serde(default)]
    pub app_thread_id: Option<ThreadId>,
    #[serde(default)]
    pub provider_session_id: Option<ProviderSessionId>,
    /// Such as `not_loaded` or `active`.
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub first_run_ordinal: Option<u64>,
    #[serde(default)]
    pub native_thread_ref: Option<Value>,
}

impl ProviderThread {
    /// A provider thread made for a queued run that has not started: the
    /// thread does not move to it yet.
    ///
    /// Ported from `isQueuedProviderThreadPlaceholder` in
    /// `upstream/packages/contracts/src/orchestrationV2.ts`.
    pub fn is_queued_placeholder(&self) -> bool {
        self.status == "not_loaded"
            && self.first_run_ordinal.is_none()
            && self.native_thread_ref.is_none()
            && self.provider_session_id.is_none()
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderSessionDetached {
    pub provider_session_id: ProviderSessionId,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderTurn {
    pub id: String,
    #[serde(default)]
    pub provider_thread_id: Option<ProviderThreadId>,
    /// Orders the turns of a provider thread.
    #[serde(default)]
    pub ordinal: u64,
    #[serde(default)]
    pub run_attempt_id: Option<RunAttemptId>,
    /// Such as `running` or `completed`.
    pub status: String,
    /// How full the model's context was after this turn, when the provider
    /// reports it.
    #[serde(default)]
    pub token_usage: Option<TokenUsage>,
}

/// A provider's report of how much of the model's context a conversation
/// holds.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TokenUsage {
    pub used_tokens: u64,
    /// The context window, when known.
    #[serde(default)]
    pub max_tokens: Option<u64>,
    #[serde(default)]
    pub input_tokens: Option<u64>,
    #[serde(default)]
    pub cached_input_tokens: Option<u64>,
    #[serde(default)]
    pub output_tokens: Option<u64>,
    #[serde(default)]
    pub reasoning_output_tokens: Option<u64>,
    /// The tokens at which the provider compacts the context by itself.
    #[serde(default)]
    pub auto_compact_threshold: Option<u64>,
    /// ISO 8601: when the provider's prompt cache for it runs out.
    #[serde(default)]
    pub prompt_cache_expires_at: Option<String>,
    /// ISO 8601.
    pub updated_at: String,
}

/// One turn: the work a user message starts.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Run {
    pub id: RunId,
    /// Orders the runs of a thread.
    pub ordinal: u64,
    /// The user's message that started it.
    pub user_message_id: MessageId,
    pub status: RunStatus,
    /// ISO 8601. `None` until the run leaves the queue and starts.
    #[serde(default)]
    pub started_at: Option<String>,
    /// ISO 8601. `None` until the run ends.
    #[serde(default)]
    pub completed_at: Option<String>,
    /// Where a queued run waits, if moved from where it was sent.
    #[serde(default)]
    pub queue_position: Option<u64>,
    /// Whether a queued run waits for the user to resume the queue, as it
    /// does after a stop.
    #[serde(default)]
    pub queue_held: bool,
    /// The provider thread the run goes to, once known.
    #[serde(default)]
    pub provider_thread_id: Option<ProviderThreadId>,
    /// The attempt under way, while one is.
    #[serde(default)]
    pub active_attempt_id: Option<RunAttemptId>,
    /// Whether the run starts the provider afresh, without the conversation so
    /// far. Such a run cannot join another.
    #[serde(default)]
    pub fresh_context: bool,
    /// The provider instance the run went to.
    #[serde(default)]
    pub provider_instance_id: Option<String>,
    /// For a run that continues one a server restart cut short, that run.
    #[serde(default)]
    pub restart_continuation_of_run_id: Option<RunId>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    Preparing,
    Queued,
    Starting,
    Running,
    Waiting,
    Completed,
    Interrupted,
    Failed,
    Cancelled,
    RolledBack,
    #[serde(other)]
    Unknown,
}

impl RunStatus {
    /// Whether the run is under way or about to be.
    pub fn is_live(self) -> bool {
        matches!(
            self,
            Self::Queued | Self::Preparing | Self::Starting | Self::Running | Self::Waiting
        )
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunAttempt {
    pub id: RunAttemptId,
    pub run_id: RunId,
    pub root_node_id: NodeId,
    pub status: RunAttemptStatus,
    /// The provider turn the attempt ran as, once known.
    #[serde(default)]
    pub provider_turn_id: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunAttemptStatus {
    /// A steer replaced this attempt with a newer one.
    Superseded,
    /// Every other status. tern only needs to tell a superseded attempt apart.
    #[serde(other)]
    Other,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversationMessage {
    pub id: MessageId,
    pub run_id: Option<RunId>,
    pub role: MessageRole,
    pub text: String,
    /// What the server stored for it, such as images.
    #[serde(default)]
    pub attachments: Vec<Value>,
    /// The completion the server delivered from delegated work.
    #[serde(default, deserialize_with = "present_delivery")]
    pub delegated_completion: Option<Value>,
    /// The automatic notification the server delivered.
    #[serde(default, deserialize_with = "present_delivery")]
    pub notification: Option<Value>,
    /// The scheduled task that sent it.
    #[serde(default)]
    pub scheduled_task_id: Option<ScheduledTaskId>,
    /// The thread of this server whose agent sent it.
    #[serde(default)]
    pub sender_thread_id: Option<ThreadId>,
    /// The thread of a linked server whose agent sent it.
    #[serde(default)]
    pub linked_sender: Option<LinkedSender>,
    /// Who sent it: `user`, or `agent` for one an agent or the server sent.
    #[serde(default)]
    pub created_by: Option<String>,
    /// Where it was sent from, such as `web` or `server`.
    #[serde(default)]
    pub creation_source: Option<String>,
}

// The server checks for the delivery key when refusing promotion.
fn present_delivery<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Value>, D::Error> {
    Value::deserialize(deserializer).map(Some)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageRole {
    User,
    Assistant,
    System,
    #[serde(other)]
    Unknown,
}

/// Something the provider asked the user and waits on, such as an approval.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeRequest {
    pub id: RuntimeRequestId,
    pub kind: RuntimeRequestKind,
    pub status: RuntimeRequestStatus,
    pub response_capability: ResponseCapability,
    /// The provider turn that asked, when known.
    #[serde(default)]
    pub provider_turn_id: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub enum RuntimeRequestKind {
    #[serde(rename = "command")]
    Command,
    #[serde(rename = "file-read")]
    FileRead,
    #[serde(rename = "file-change")]
    FileChange,
    #[serde(rename = "mcp-elicitation")]
    McpElicitation,
    #[serde(rename = "permission")]
    Permission,
    #[serde(rename = "dynamic_tool_call")]
    DynamicToolCall,
    #[serde(rename = "user_input")]
    UserInput,
    #[serde(rename = "auth_refresh")]
    AuthRefresh,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeRequestStatus {
    Pending,
    Resolved,
    Expired,
    Cancelled,
    #[serde(other)]
    Unknown,
}

/// How the user's answer can reach the provider.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct ResponseCapability {
    #[serde(rename = "type")]
    pub kind: ResponseCapabilityKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResponseCapabilityKind {
    /// The provider process that asked is still there to take the answer.
    Live,
    /// The answer goes to the provider as a message.
    Message,
    /// The provider process is gone, so the request can no longer be answered.
    NotResumable,
    #[serde(other)]
    Unknown,
}

/// A choice the provider offers for an approval.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct ApprovalOption {
    pub decision: ApprovalDecision,
    pub label: String,
    #[serde(default)]
    pub warning: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ApprovalDecision {
    Accept,
    AcceptForSession,
    AcceptAlways,
    Decline,
    Cancel,
    /// A decision a newer server offers. tern never sends it.
    #[serde(other, skip_serializing)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileSearchResult {
    pub file_name: String,
    #[serde(default)]
    pub line: Option<u64>,
    #[serde(default)]
    pub preview: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct WebSearchResult {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct FileChangeDetail {
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct PlanStep {
    pub text: String,
    pub status: PlanStepStatus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanStepStatus {
    Pending,
    Running,
    Completed,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoticeLevel {
    Info,
    Warning,
    Error,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct ProviderFailure {
    pub class: String,
    pub message: String,
    /// What failed, for the few failures tern offers a way out of, such as
    /// `crate::project::PROJECT_FOLDER_MISSING`.
    #[serde(default)]
    pub code: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserInputQuestion {
    pub id: String,
    /// A short label for the question.
    pub header: String,
    pub question: String,
    pub options: Vec<UserInputOption>,
    #[serde(default)]
    pub multi_select: Option<bool>,
    /// Whether the user may type an answer of their own. `None` means yes.
    #[serde(default)]
    pub allow_custom_answer: Option<bool>,
    /// A suggested answer to start from.
    #[serde(default)]
    pub initial_answer: Option<String>,
    /// `None` means the provider did not say.
    #[serde(default)]
    pub required: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct UserInputOption {
    pub label: String,
    pub description: String,
    /// What to send for this option. Without it, the label is sent.
    #[serde(default)]
    pub value: Option<String>,
}

/// A row of the conversation.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectedTurnItem {
    pub position: u32,
    pub visibility: TurnItemVisibility,
    pub source_thread_id: ThreadId,
    pub source_item_id: TurnItemId,
    pub item: TurnItem,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnItemVisibility {
    /// An item of this thread.
    Local,
    /// An item of the thread this one was forked from.
    Inherited,
    Synthetic,
    #[serde(other)]
    Unknown,
}

/// The thread, on a linked server, whose agent sent a message.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkedSender {
    pub environment_id: String,
    pub thread_id: ThreadId,
    pub title: String,
}

/// One step of a turn: a message, a tool call, a request to the user, and so on.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnItem {
    pub id: TurnItemId,
    pub thread_id: ThreadId,
    pub run_id: Option<RunId>,
    pub node_id: Option<NodeId>,
    /// Orders the items of a thread.
    pub ordinal: u64,
    pub status: TurnItemStatus,
    /// What the provider calls this step, when it names it.
    #[serde(default)]
    pub title: Option<String>,
    /// ISO 8601: when the item started.
    #[serde(default)]
    pub started_at: Option<String>,
    /// Why a tool did not run, such as `declined`.
    #[serde(default)]
    pub tool_non_execution_kind: Option<String>,
    /// ISO 8601: when the item last changed.
    #[serde(default)]
    pub updated_at: Option<String>,
    /// ISO 8601: when the item finished.
    #[serde(default)]
    pub completed_at: Option<String>,
    /// The provider thread the item came from, when known.
    #[serde(default)]
    pub provider_thread_id: Option<ProviderThreadId>,
    #[serde(flatten)]
    pub content: TurnItemContent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnItemStatus {
    Idle,
    Pending,
    Running,
    Waiting,
    Completed,
    Failed,
    Cancelled,
    Interrupted,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TurnItemContent {
    #[serde(rename_all = "camelCase")]
    UserMessage {
        message_id: MessageId,
        text: String,
        input_intent: UserMessageInputIntent,
        /// What the server stored for it, such as images.
        #[serde(default)]
        attachments: Vec<Value>,
        /// What the text's context links, such as an image's chip, refer to.
        #[serde(default, deserialize_with = "crate::command::readable_context")]
        context: Option<crate::command::MessageContext>,
        /// The scheduled task that sent it, for a run a schedule started.
        #[serde(default)]
        scheduled_task_id: Option<ScheduledTaskId>,
        /// The thread of this server whose agent sent it.
        #[serde(default)]
        sender_thread_id: Option<ThreadId>,
        /// The thread of a linked server whose agent sent it.
        #[serde(default)]
        linked_sender: Option<LinkedSender>,
        /// Who sent it: `user`, or `agent` for one an agent or the server
        /// sent.
        #[serde(default)]
        created_by: Option<String>,
        /// Where it was sent from, such as `web` or `server`.
        #[serde(default)]
        creation_source: Option<String>,
    },
    /// While it streams, the item arrives again and again, each time with the
    /// whole text so far.
    #[serde(rename_all = "camelCase")]
    AssistantMessage {
        message_id: MessageId,
        text: String,
        #[serde(default)]
        streaming: bool,
    },
    /// The provider asks to go ahead with something. The answer goes to the
    /// [`RuntimeRequest`] with the same id.
    #[serde(rename_all = "camelCase")]
    ApprovalRequest {
        request_id: RuntimeRequestId,
        request_kind: RuntimeRequestKind,
        /// The tool of tern's own server it asks to call, as
        /// `<server>.<tool>`. Other approvals name none.
        #[serde(default)]
        tool_name: Option<String>,
        /// What it asks to do, such as the command to run.
        #[serde(default)]
        prompt: Option<String>,
        #[serde(default)]
        reason: Option<String>,
        /// The choices to offer instead of the usual ones.
        #[serde(default)]
        options: Option<Vec<ApprovalOption>>,
    },
    /// The provider asks the user questions. The answers go to the
    /// [`RuntimeRequest`] with the same id.
    #[serde(rename_all = "camelCase")]
    UserInputRequest {
        request_id: RuntimeRequestId,
        questions: Vec<UserInputQuestion>,
    },
    RunInterruptRequest,
    RunInterruptResult,
    /// The model's thinking. Streams like a message.
    Reasoning {
        text: String,
    },
    #[serde(rename_all = "camelCase")]
    CommandExecution {
        input: String,
        #[serde(default)]
        exit_code: Option<i64>,
        /// What it printed. The stream leaves it out and sets `output_omitted`,
        /// and [`GET_TURN_ITEM`] fetches it.
        #[serde(default)]
        output: Option<String>,
        #[serde(default)]
        output_omitted: Option<bool>,
    },
    #[serde(rename_all = "camelCase")]
    FileChange {
        file_name: String,
        #[serde(default)]
        changes: Option<Vec<FileChangeDetail>>,
        /// The change as a unified diff. The stream leaves it out, and
        /// [`GET_TURN_ITEM`] fetches it.
        #[serde(default)]
        diff_str: Option<String>,
    },
    FileSearch {
        #[serde(default)]
        pattern: Option<String>,
        #[serde(default)]
        results: Option<Vec<FileSearchResult>>,
    },
    WebSearch {
        #[serde(default)]
        patterns: Option<Vec<String>>,
        #[serde(default)]
        results: Option<Vec<WebSearchResult>>,
    },
    /// A call to a tool the provider brought, such as an MCP tool.
    #[serde(rename_all = "camelCase")]
    DynamicTool {
        #[serde(default)]
        tool_name: Option<String>,
        /// The image the tool opened, such as a screenshot a read looked at,
        /// as the path the provider gave.
        #[serde(default)]
        viewed_image_path: Option<String>,
        #[serde(default)]
        input: Option<Value>,
        /// What it returned. The stream leaves it out and sets
        /// `output_omitted`, and [`GET_TURN_ITEM`] fetches it.
        #[serde(default)]
        output: Option<Value>,
        #[serde(default)]
        output_omitted: Option<bool>,
    },
    /// The agent's task list, rewritten as it works.
    TodoList {
        steps: Vec<PlanStep>,
    },
    /// A plan the agent proposes, in Markdown.
    ProposedPlan {
        markdown: String,
    },
    #[serde(rename_all = "camelCase")]
    SystemNotice {
        message: String,
        #[serde(default)]
        level: Option<NoticeLevel>,
        /// Set when the notice says an MCP server needs the user to sign in.
        #[serde(default)]
        mcp_sign_in: Option<McpSignInNotice>,
        /// Set when the notice says an MCP server failed to start: which
        /// server, and why.
        #[serde(default)]
        mcp_startup: Option<McpStartupNotice>,
    },
    Error {
        failure: ProviderFailure,
    },
    Notification {
        summary: String,
    },
    #[serde(rename_all = "camelCase")]
    Compaction {
        #[serde(default)]
        summary: Option<String>,
        /// The tokens the context held after compacting.
        #[serde(default)]
        after_token_count: Option<u64>,
    },
    ThreadCreated,
    /// A snapshot of the workspace, which the conversation does not show.
    Checkpoint,
    /// An item type tern does not show yet, or one a newer server added.
    #[serde(other)]
    Other,
}

/// The MCP server a notice asks the user to sign in to.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct McpSignInNotice {
    pub server: String,
}

/// The MCP server a notice says failed to start, and why.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct McpStartupNotice {
    pub server: String,
    pub failure: McpStartupFailure,
}

/// Why an MCP server failed to start, as the server sorts it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum McpStartupFailure {
    /// The server wants the user to sign in.
    SignIn,
    /// The server comes with a desktop app that is not installed.
    MissingDesktopApp,
    /// The server's command names a program that is not there.
    MissingProgram,
    Other,
    /// A kind a newer server added.
    #[serde(other)]
    Unknown,
}

impl McpStartupFailure {
    /// The kind as the wire names it.
    pub fn key(self) -> &'static str {
        match self {
            Self::SignIn => "signIn",
            Self::MissingDesktopApp => "missingDesktopApp",
            Self::MissingProgram => "missingProgram",
            Self::Other => "other",
            Self::Unknown => "unknown",
        }
    }

    /// The kind `key` names, if tern knows it.
    pub fn from_key(key: &str) -> Option<Self> {
        [
            Self::SignIn,
            Self::MissingDesktopApp,
            Self::MissingProgram,
            Self::Other,
        ]
        .into_iter()
        .find(|kind| kind.key() == key)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UserMessageInputIntent {
    TurnStart,
    /// Sent while a run was under way, to start the next one.
    QueuedTurn,
    Steer,
    PromotedQueuedToSteer,
    #[serde(other)]
    Unknown,
}
