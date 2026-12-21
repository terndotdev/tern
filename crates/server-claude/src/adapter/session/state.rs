//! What a session keeps, under its lock.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use serde_json::{Map, Value};

use super::text::TextBuffers;
use crate::adapter::attachments::{Budget, Digests, Used};
use crate::homes::Hold;
use crate::model::CompiledSelection;
use crate::pipe::QueryControl;
use crate::query::runner::EndClassifier;
use crate::usage::tokens::{LedgerUsage, ModelLedger};

/// A session's state.
#[derive(Default)]
pub(crate) struct State {
    pub closed: bool,
    /// The native session the live query runs, when one runs (`queryContext.nativeThreadId`).
    pub live_native_thread: Option<String>,
    /// Native sessions that hold a conversation, so a turn resumes them instead of starting
    /// them under their id (`openedNativeThreads`).
    pub opened_native_threads: HashSet<String>,
    /// Native sessions Claude Code reported gone on resume; `resumeThread` fails them into a
    /// fresh session (`missingNativeThreads`).
    pub missing_native_threads: HashSet<String>,
    /// The title tern last applied to each native session, so a turn renames it only when the
    /// thread's title changed (`appliedSessionTitles`).
    pub applied_session_titles: HashMap<String, String>,
    /// Each native session's attachment budget (`pdfBudgets`).
    pub attachment_budgets: HashMap<String, Budget>,
    /// The app notes each native session holds, as digests (`deliveredAppContext`).
    pub delivered_app_context: HashMap<String, Digests>,
    /// The provider thread last seen for each native session (`lastProviderThreadByNativeThread`).
    pub last_provider_thread: HashMap<String, Map<String, Value>>,
    /// The query Claude runs (`queryContext`).
    pub live: Option<LiveQuery>,
    /// The turn running on it (`activeTurn`).
    pub active_turn: Option<ActiveTurn>,
    /// Claude's home, held while Claude works in it ([`super::Session::hold_home`]).
    pub home: Option<Hold>,
    /// What each query opened so far was numbered, so a query's late frames find their own.
    pub next_query: u64,
    /// The assistant's and the reasoning's streamed text, not yet sent.
    pub assistant_text: TextBuffers,
    pub reasoning_text: TextBuffers,
    /// A start-up retry runs under another id, and a later turn resumes that one
    /// (`clearedNativeSessions`).
    pub cleared_native_sessions: HashMap<String, String>,
    /// How the query that last ended echoed prompts, for the turn it leaves to settle.
    pub ended_query_echo: Option<EchoMode>,
    /// The requests Claude waits on, by id (`pendingRuntimeRequests`).
    pub pending_requests: HashMap<String, PendingRequest>,
    /// The MCP requests the person allowed for the session, by server and message
    /// (`mcpElicitationSessionGrants`).
    pub mcp_session_grants: HashSet<String>,
    /// The subagents Claude started, by task id (`sessionSubagentsByTaskId`).
    pub subagents: HashMap<String, Subagent>,
    /// The task each `Agent` call started (`sessionSubagentTaskIdsByToolUseId`).
    pub subagent_tasks: HashMap<String, String>,
    /// What an `Agent` call asked for, until its task starts (`pendingSubagentLaunchesByToolUseId`),
    /// oldest first.
    pub pending_launches: Vec<(String, Launch)>,
    /// A subagent's frames that came before its task started, by its `Agent` call
    /// (`pendingSubagentFramesByToolUseId`), oldest first.
    pub pending_frames: Vec<(String, Vec<Value>)>,
    /// The calls subagents run, in their child threads (`subagentToolCalls`).
    pub subagent_tool_calls: HashMap<String, ToolCall>,
    /// Background work and the wakes it brings.
    pub wakes: super::wakes::Wakes,
    /// Each native session's `/goal`, `Null` once cleared (`goalsByNativeThread`).
    pub goals: HashMap<String, Value>,
    /// MCP servers each native session was told need a sign-in, as `native\0server`
    /// (`announcedMcpSignIns`).
    pub announced_mcp_sign_ins: HashSet<String>,
    /// Numbers the stall watches, so a stale one finds it was replaced.
    pub next_watch: u64,
    /// The start-up step the session last showed (`reportedStartupPhase`).
    pub startup_phase: Option<String>,
}

impl State {
    /// The live query for a native thread, including a new ID reported by Claude's init frame.
    pub(super) fn live_query_for(&self, native: &str) -> Option<&LiveQuery> {
        self.live.as_ref().filter(|live| {
            !live.stopping
                && (live.native_thread_id == native
                    || self
                        .cleared_native_sessions
                        .get(&live.native_thread_id)
                        .is_some_and(|id| id == native))
        })
    }
}

/// What an `Agent` call asked for (`PendingClaudeSubagentLaunch`).
#[derive(Debug, Clone, Default)]
pub(crate) struct Launch {
    pub model: Option<String>,
    pub effort: Option<String>,
    /// The subagent's `Agent` call that started this one, for a nested subagent.
    pub owner_tool_use_id: Option<String>,
}

/// A subagent Claude started (`ActiveClaudeSubagent`).
#[derive(Debug, Clone)]
pub(crate) struct Subagent {
    /// The `OrchestrationV2Subagent`.
    pub task: Map<String, Value>,
    pub native_task_type: Option<String>,
    pub root_node_id: Value,
    pub child_thread_id: String,
    pub child_root_node_id: String,
    /// The child thread was reported.
    pub child_thread_created: bool,
    pub turn_item_id: String,
    pub turn_item_ordinal: u64,
    /// The provider turn that started it, whose cards group it.
    pub provider_turn_id: String,
    pub provider_thread_id: String,
    /// The `Agent` call that started it.
    pub run_tool_use_id: Option<String>,
    pub effort: Option<String>,
    pub next_child_item_ordinal: u64,
    pub result_native_item_id: String,
    pub result_item_ordinal: Option<u64>,
    pub last_assistant_text: Option<String>,
    pub last_assistant_message_id: Option<String>,
    /// The query it runs in ([`LiveQuery::number`]), whose end ends it.
    pub query: u64,
}

impl Subagent {
    pub(crate) fn status(&self) -> &str {
        self.task["status"].as_str().unwrap_or_default()
    }

    pub(crate) fn place(&self) -> Place {
        Place::Child {
            thread_id: self.child_thread_id.clone(),
            root_node_id: self.child_root_node_id.clone(),
        }
    }

    /// The next ordinal in the child thread.
    pub(crate) fn next_ordinal(&mut self) -> u64 {
        self.next_child_item_ordinal += 1;
        self.next_child_item_ordinal
    }
}

/// A request Claude waits on (`pendingRuntimeRequests`' values).
#[derive(Debug, Clone)]
pub(crate) struct PendingRequest {
    /// `ProviderRequestKind`, or `user_input` for questions.
    pub kind: String,
    /// The query that asked ([`LiveQuery::number`]), whose end cancels it.
    pub query: u64,
}

/// The query Claude runs for one native session (`ClaudeLiveQueryContext`).
pub(crate) struct LiveQuery {
    pub pid: Arc<std::sync::atomic::AtomicU32>,
    /// Which query this is ([`State::next_query`]).
    pub number: u64,
    pub native_thread_id: String,
    pub control: Arc<dyn QueryControl>,
    /// What the query was opened under, so a turn that would open it the same reuses it.
    pub policy_key: String,
    pub query_identity: String,
    pub api_model_id: String,
    /// The selection the query runs, which a model change can apply to it live.
    pub selection: Option<CompiledSelection>,
    pub launch_settings: Option<Map<String, Value>>,
    /// Being closed by tern: a Stop or a replacement.
    pub stopping: bool,
    pub received_init: bool,
    pub claude_code_version: Option<String>,
    pub opened_permission_mode: String,
    pub permission_mode: String,
    /// The provider turn the query last ran (`lastTurn.providerTurnId`).
    pub last_turn: Option<String>,
    /// The per-model totals Claude's last result reported, to measure the next one's growth.
    pub model_ledger: Option<ModelLedger>,
    /// How the query ends, as its frames tell it.
    pub end: EndClassifier,
    /// Ends when the query's frames end.
    pub closed: tokio::sync::watch::Receiver<bool>,
    /// How this CLI echoes the prompts it takes (`promptEchoMode`).
    pub echo_mode: EchoMode,
    /// An MCP server was still connecting or needed a sign-in when the query started, so a
    /// result asks which need one (`checkMcpSignIns`).
    pub check_mcp_sign_ins: bool,
    /// What Claude said of its MCP servers just before the result being read.
    pub result_mcp_statuses: Option<Vec<Value>>,
    /// The result being read reported a context window not seen before
    /// (`resultsReportingNewContextWindow`).
    pub result_new_window: bool,
    /// The query sent its first API request; only that one is start-up (`requestedQueries`).
    pub requested: bool,
}

/// How a CLI echoes the prompts it takes (`promptEchoMode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EchoMode {
    /// Not seen yet.
    Unknown,
    /// It reports a prompt's lifecycle, but no echo was seen yet.
    Acknowledged,
    /// It echoes a prompt on the first frame that answers it.
    Early,
    /// It echoes a prompt only on its result.
    ResultOnly,
}

/// A steer Claude has not read yet (`pendingSteers`' values).
#[derive(Debug, Clone)]
pub(crate) struct PendingSteer {
    pub message_id: String,
    pub text: String,
    /// The query it was sent to ([`LiveQuery::number`]).
    pub query: u64,
    /// What its files took of the attachment budget, refunded when Claude drops it unread.
    pub reserved: Used,
    /// The notes the turn counted as sent once this steer carried them, and before it.
    pub app_context_offered: Option<Digests>,
    pub app_context_before: Option<Digests>,
}

/// The reply the turn last sent (`lastReply`), which a steer or a held result completes.
#[derive(Debug, Clone)]
pub(crate) struct Reply {
    pub native_item_id: String,
    pub text: String,
    pub started_at: String,
}

/// A text block of the reply the stream opened (`streamItems`).
#[derive(Debug, Clone)]
pub(crate) struct StreamItem {
    pub started_at: String,
    /// What the block ends as once the stream completes it.
    pub status: &'static str,
    /// Its text once the stream completed it.
    pub text: Option<String>,
}

/// The turn's reply text (`ActiveClaudeTurnContext.assistant`).
#[derive(Debug, Default)]
pub(crate) struct Assistant {
    /// A result's text, sent as the reply when no message carried one.
    pub fallback_text: String,
    pub earlier_fallback_text: String,
    pub fallback_native_item_id: String,
    pub emitted_native_item_ids: HashSet<String>,
    /// Stream block index to the item it streams.
    pub stream_blocks: HashMap<u64, String>,
    pub next_block_index: HashMap<String, u64>,
    pub snapshot_block_index: HashMap<String, u64>,
    pub stream_items: HashMap<String, StreamItem>,
    pub last_reply: Option<Reply>,
    pub notice_texts: HashSet<String>,
}

/// Where a call shows (`ActiveClaudeToolCall`'s thread, run and root node).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Place {
    /// On the turn.
    Turn,
    /// In a subagent's child thread.
    Child {
        thread_id: String,
        root_node_id: String,
    },
}

/// A tool call the turn started (`ActiveClaudeToolCall`).
#[derive(Debug, Clone)]
pub(crate) struct ToolCall {
    pub place: Place,
    pub native_item_id: String,
    pub tool_name: String,
    pub classification: crate::adapter::tool::Classification,
    pub input: Value,
    pub ordinal: u64,
    pub started_at: String,
    /// The display name and icon the CLI gave it (`mcpToolPresentation`).
    pub presentation: Option<Value>,
}

/// A thinking block (`reasoning.blocks`).
#[derive(Debug, Clone)]
pub(crate) struct ReasoningBlock {
    pub started_at: String,
    pub ordinal: u64,
    pub text: String,
}

/// The turn's thinking (`ActiveClaudeTurnContext.reasoning`).
#[derive(Debug, Default)]
pub(crate) struct Reasoning {
    /// The API message the stream is in.
    pub message_id: Option<String>,
    pub stream_blocks: HashMap<u64, String>,
    pub next_block_index: HashMap<String, u64>,
    pub snapshot_block_index: HashMap<String, u64>,
    /// Snapshot frames already read, by uuid.
    pub snapshots: HashSet<String>,
    pub blocks: HashMap<String, ReasoningBlock>,
}

/// A turn on the live query (`ActiveClaudeTurnContext`).
#[derive(Debug)]
pub(crate) struct ActiveTurn {
    /// The `ProviderAdapterV2TurnInput`.
    pub input: Value,
    pub native_thread_id: String,
    pub native_turn_id: String,
    pub provider_turn_id: String,
    /// The last root assistant message, which a rollback or a fork targets.
    pub native_message_cursor: Option<String>,
    pub started_at: String,
    pub item_ordinals: HashMap<String, u64>,
    pub assistant: Assistant,
    pub reasoning: Reasoning,
    /// The calls still running, by id (`toolCalls`).
    pub tool_calls: HashMap<String, ToolCall>,
    /// The context the current API message filled (`streamUsage`), and when its request went
    /// out.
    pub stream_usage: Option<Value>,
    pub stream_requested_at_ms: Option<i64>,
    /// The API message `stream_usage` measures (`streamUsage.messageId`).
    pub stream_message_id: Option<String>,
    /// The window Claude compacts against, `""` for its default (`autoCompactWindow`).
    pub auto_compact_window: String,
    /// The selection's context window.
    pub max_tokens: Option<u64>,
    pub root_models: Vec<String>,
    pub executed_model: Option<String>,
    pub authentication_failure_message: Option<String>,
    /// Limits a rejection reported, each with when it resets.
    pub rejected_rate_limit_types: HashSet<String>,
    pub rate_limit_reset_times: Vec<(String, Option<String>)>,
    /// The last root assistant message's rate limit: `(type, resetAt)`.
    pub latest_assistant_rate_limit: Option<(Option<String>, Option<String>)>,
    pub steered_segment_usage: Vec<Value>,
    pub steered_ledger_usage: Option<LedgerUsage>,
    /// Tern asked the turn to stop (`interruptedTurns`).
    pub interrupted: bool,
    /// The prompt's uuid; `None` for a continuation, which sends none.
    pub prompt_uuid: Option<String>,
    /// Claude echoed the prompt, so frames are the turn's (`promptEcho`).
    pub prompt_echo_confirmed: bool,
    /// Claude said it started the prompt (`promptStarted`).
    pub prompt_started: bool,
    /// Gated frames seen before the echo (`gatedFramesBeforeEcho`).
    pub gated_frames_before_echo: u32,
    /// Root frames held until the echo says they are the turn's (`heldRootFrames`).
    pub held_root_frames: Vec<serde_json::Value>,
    /// Steers sent and not read yet, oldest first (`pendingSteers`).
    pub pending_steers: Vec<(String, PendingSteer)>,
    pub steer_uuids: HashSet<String>,
    /// The turn is ending, so a steer would start a turn nobody asked for (`steersClosed`).
    pub steers_closed: bool,
    /// A steer was sent (`steeredTurns`).
    pub steered: bool,
    /// A completed result kept while Claude still owes a steer its answer, with its ledger
    /// growth (`heldResult`).
    pub held_result: Option<(serde_json::Value, Option<LedgerUsage>)>,
    /// The query it runs on ([`LiveQuery::number`]).
    pub query: u64,
    /// The query's policy: whether a request the CLI forwards needs a person
    /// (`requiresClaudeApproval`), and the permission mode it opened with.
    pub requires_approval: bool,
    pub permission_mode: String,
    /// Plans the turn showed, by projection (`planIds`).
    pub plan_ids: HashMap<String, String>,
    /// Plans `ExitPlanMode` proposed while the call's frame was held for the echo, shown once it
    /// is released (`heldProposedPlansByToolUseId`).
    pub held_plans: HashMap<String, String>,
    /// The subagents the turn started or changed, by task (`subagentsByTaskId`): how many
    /// numbers a new child thread, and any marks the turn's token usage as having subagents.
    pub subagent_task_ids: HashSet<String>,
    /// Background work that is not a subagent (`ignoredTaskIds`).
    pub ignored_task_ids: HashSet<String>,
    /// A continuation saw Claude open its turn (`nativeWakeStarted`).
    pub wake_started: bool,
    /// The app notes the turn's prompt or a steer carried, which Claude holds once the turn
    /// completes (`appContextOffered`).
    pub app_context_offered: Option<Digests>,
    /// The compaction running in the turn, as its item (`compaction`).
    pub compaction: Option<Map<String, Value>>,
    /// How the turn's `/compact` ended: `Some(error)` when it failed (`compactionFailure`).
    pub compaction_failure: Option<Option<String>>,
    /// The context a compaction left, until a request measures it again (`compactionTokens`).
    pub compaction_tokens: Option<u64>,
    /// The API errors Claude retries (`providerRetries`).
    pub provider_retry: Option<ProviderRetry>,
    /// Retrying or waiting outlasted its budget, so tern stopped the turn and it fails with this
    /// (`retryBudgetFailure`).
    pub retry_budget_failure: Option<Value>,
    /// A request went out and nothing answered it yet: the watch's number, which a later
    /// request or an answer replaces (`unansweredRequestSince`).
    pub unanswered_request: Option<u64>,
    /// The wait on that request, cancelled once it is answered or the turn ends
    /// (`unansweredRequestWatch`).
    pub unanswered_watch: Option<tokio::task::AbortHandle>,
    /// An active goal saw Claude work this turn (`goalCheckedTurns`).
    pub goal_checked: bool,
}

/// An API error Claude retries (`ActiveClaudeProviderRetry`).
#[derive(Debug, Clone)]
pub(crate) struct ProviderRetry {
    pub retry: Value,
    pub failure: Value,
    pub started_at: String,
    pub item_ordinal: u64,
}

impl ActiveTurn {
    /// The request was answered, or the turn ends: nothing waits on it any more.
    pub(crate) fn clear_unanswered_watch(&mut self) {
        self.unanswered_request = None;
        if let Some(watch) = self.unanswered_watch.take() {
            watch.abort();
        }
    }

    pub(crate) fn thread_id(&self) -> &str {
        self.input["threadId"].as_str().unwrap_or_default()
    }

    pub(crate) fn run_id(&self) -> &Value {
        &self.input["runId"]
    }

    pub(crate) fn root_node_id(&self) -> &Value {
        &self.input["rootNodeId"]
    }

    pub(crate) fn provider_thread_id(&self) -> &str {
        self.input["providerThread"]["id"]
            .as_str()
            .unwrap_or_default()
    }

    pub(crate) fn provider_turn_ordinal(&self) -> u64 {
        self.input["providerTurnOrdinal"].as_u64().unwrap_or(0)
    }

    /// `resolveItemOrdinal`: the turn's items are numbered from its ordinal times 100.
    pub(crate) fn item_ordinal(&mut self, native_item_id: &str) -> u64 {
        if let Some(ordinal) = self.item_ordinals.get(native_item_id) {
            return *ordinal;
        }
        let ordinal = self.provider_turn_ordinal() * 100 + self.item_ordinals.len() as u64 + 1;
        self.item_ordinals
            .insert(native_item_id.to_owned(), ordinal);
        ordinal
    }
}
