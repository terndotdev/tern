//! What a driver adds to the generic ACP adapter (`AcpAdapterV2Flavor`). The generic flavor,
//! which `acpRegistry` instances run, adds nothing; Antigravity's sets the hooks below. Only the
//! hooks Antigravity or the generic path uses are ported: the ones only the dropped drivers set
//! (`docs/bridge-to-rust.md`, "Decided") are not.

use std::sync::Arc;
use std::time::Duration;

use futures_util::future::BoxFuture;
use serde_json::Value;

use super::capabilities::acp_provider_capabilities;
use super::host::AttachmentPath;
use crate::model::AcpToolCallState;
use crate::runtime::RuntimeEvent;

/// A subagent's status (`AcpAdapterV2SubagentUpdate["status"]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code, reason = "Antigravity's flavor reports the rest")]
pub(crate) enum SubagentStatus {
    Pending,
    Running,
    Idle,
    Completed,
    Failed,
    Interrupted,
    Cancelled,
}

impl SubagentStatus {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Running => "running",
            Self::Idle => "idle",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Interrupted => "interrupted",
            Self::Cancelled => "cancelled",
        }
    }

    /// `acpSubagentStatusIsTerminal`.
    pub(crate) fn is_terminal(self) -> bool {
        !self.blocks_settlement()
    }

    /// `acpSubagentStatusBlocksTurnSettlement`.
    pub(crate) fn blocks_settlement(self) -> bool {
        matches!(self, Self::Running | Self::Pending)
    }
}

/// `AcpAdapterV2SubagentUpdate`: a subagent as a tool call of the agent's reports it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SubagentUpdate {
    pub native_task_id: String,
    pub prompt: String,
    pub title: Option<String>,
    pub model: Option<String>,
    pub status: SubagentStatus,
    pub child_session_id: Option<String>,
    pub result: Option<String>,
    /// `false` shows the tool call as well; `None` and `true` show the subagent alone.
    pub suppress_normal_tool: Option<bool>,
}

/// What an entry of a subagent's transcript is (`AcpSubagentTranscriptEntry["kind"]`).
#[derive(Debug, Clone, PartialEq)]
#[allow(dead_code, reason = "Antigravity's flavor reads transcripts")]
pub(crate) enum TranscriptKind {
    Reasoning {
        text: String,
        running: bool,
        title: Option<String>,
    },
    Tool {
        tool_call: Box<AcpToolCallState>,
        /// `projectedStatus: "interrupted"`.
        interrupted: bool,
    },
    AssistantMessage {
        text: String,
    },
    UserMessage {
        text: String,
    },
    Error {
        message: String,
    },
}

impl TranscriptKind {
    pub(crate) fn name(&self) -> &'static str {
        match self {
            Self::Reasoning { .. } => "reasoning",
            Self::Tool { .. } => "tool",
            Self::AssistantMessage { .. } => "assistant_message",
            Self::UserMessage { .. } => "user_message",
            Self::Error { .. } => "error",
        }
    }
}

/// `AcpSubagentTranscriptEntry`: one entry of what a subagent did, as its transcript records it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct TranscriptEntry {
    pub item_id: String,
    pub kind: TranscriptKind,
    pub created_at: Option<String>,
    /// Names the transcript an entry came from when one subagent call runs several children.
    pub child_key: Option<String>,
}

/// A sibling subagent of the same root session (`readSubagentTranscript`'s `siblings`).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Sibling {
    pub native_task_id: String,
    pub title: Option<String>,
    pub prompt: String,
}

/// `readSubagentTranscript`'s input.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct TranscriptRequest {
    pub session_id: String,
    pub native_task_id: String,
    pub child_session_id: Option<String>,
    pub launch_title: Option<String>,
    pub launch_prompt: String,
    pub siblings: Vec<Sibling>,
    pub finalize: bool,
}

/// The flavor's hooks. Every default is the generic flavor's.
pub(crate) trait Flavor: Send + Sync + 'static {
    /// `extractSubagentUpdate`: the subagent a tool call starts or reports, if it is one.
    fn extract_subagent_update(&self, _tool_call: &AcpToolCallState) -> Option<SubagentUpdate> {
        None
    }

    /// Whether the flavor reports subagents at all (`flavor.extractSubagentUpdate !== undefined`).
    fn reports_subagents(&self) -> bool {
        false
    }

    /// `normalizeToolCall`.
    fn normalize_tool_call(&self, tool_call: AcpToolCallState) -> AcpToolCallState {
        tool_call
    }

    /// `subagentsIdleOnTurnCompletion`: subagents still working when the turn completes go idle.
    fn subagents_idle_on_turn_completion(&self) -> bool {
        false
    }

    /// Whether the flavor reads subagent transcripts (`readSubagentTranscript !== undefined`).
    fn reads_subagent_transcripts(&self) -> bool {
        false
    }

    /// `readSubagentTranscript`. It reads local files, so it runs on the caller's thread: the
    /// final read of a subagent that ended runs before its end is shown, as upstream's does.
    /// An error reads as no entries.
    fn read_subagent_transcript(
        &self,
        _request: &TranscriptRequest,
    ) -> Result<Vec<TranscriptEntry>, String> {
        Ok(Vec::new())
    }

    /// `deferFinalizeForBackgroundWork`, read from the agent's `initialize` answer: a turn
    /// whose prompt ended waits for the work it left running before it completes.
    fn defers_finalize_for_background_work(&self, _initialize: &Value) -> bool {
        false
    }

    /// `replyEndsWithUsageUpdate`: the agent's reply ends with a `usage_update`, so output after
    /// the prompt ended holds the turn open until one comes.
    fn reply_ends_with_usage_update(&self) -> bool {
        false
    }

    /// Whether the flavor has `toolOutlivesPrompt` at all.
    fn has_outliving_tools(&self) -> bool {
        false
    }

    /// `toolOutlivesPrompt`: a running tool that goes on after the prompt ends, which a settled
    /// turn waits for.
    fn tool_outlives_prompt(&self, _tool_call: &AcpToolCallState) -> bool {
        false
    }

    /// `postSettleCommandHold`'s `timeout`, when the flavor has one.
    fn post_settle_command_hold(&self) -> Option<CommandHold> {
        None
    }

    /// `postSettleCommandHold.isCommand`: a tool that is a command the hold covers.
    fn is_held_command(&self, _tool_call: &AcpToolCallState) -> bool {
        false
    }

    /// `subagentsOutlivingPrompt`: of `native_task_ids`, the subagents of the root session
    /// still at work; `None` when the flavor cannot tell. It reads local files, so it is called
    /// off the session's lock.
    fn subagents_outliving_prompt(
        &self,
        _session_id: &str,
        _native_task_ids: &[String],
    ) -> Option<Vec<String>> {
        None
    }

    /// Whether the flavor has `subagentsOutlivingPrompt` at all.
    fn reports_subagents_at_work(&self) -> bool {
        false
    }

    /// `hasPendingReply`: whether the agent is still writing a reply the session has not
    /// shown; `None` when the flavor cannot tell. It reads local files, so it is called off the
    /// session's lock.
    fn has_pending_reply(&self, _session_id: &str) -> Option<bool> {
        None
    }

    /// `enablePostSettleContinuation`, read from the agent's `initialize` answer: the agent
    /// works on after its turn ended, and what it says then is buffered for a continuation run
    /// the session offers.
    fn enables_post_settle_continuation(&self, _initialize: &Value) -> bool {
        false
    }

    /// `wakeOnDetachedRequest`: a request the agent sends after its turn ended waits for a
    /// continuation run, and one open holds a settled turn.
    fn wake_on_detached_request(&self) -> bool {
        false
    }

    /// `promptInactivityTimeout`: a prompt the agent shows no progress on for this long is
    /// stopped and the agent restarted.
    fn prompt_inactivity_timeout(&self) -> Option<Duration> {
        None
    }

    /// `runtimeHarness`: the agent's name in what tern says of it.
    fn harness_name(&self) -> Option<&'static str> {
        None
    }

    /// `watchPromptOutcome`: arms a check of the prompt's real outcome, before it is sent.
    fn watch_prompt_outcome(&self, _session_id: &str) -> Option<Arc<dyn PromptOutcomeCheck>> {
        None
    }

    /// Whether the flavor has `watchPromptOutcome` at all.
    fn watch_prompt_outcome_armed(&self) -> bool {
        false
    }

    /// `preserveRuntimeOnSettledInterrupt`: Stop on a turn whose prompt ended sends no cancel,
    /// which would end the agent's running commands.
    fn preserves_runtime_on_settled_interrupt(&self) -> bool {
        false
    }

    /// Whether the flavor has `hasPendingReply` at all.
    fn reads_pending_reply(&self) -> bool {
        false
    }

    /// `capabilities`: what the driver's sessions can do before an agent answers.
    fn capabilities(&self) -> Value {
        acp_provider_capabilities()
    }

    /// `supportsNativeGoals`, when the flavor reads it: whether the agent runs `/goal` itself.
    fn supports_native_goals(&self) -> Option<bool> {
        None
    }

    /// `mcpOverHttp`: the agent gets T3's MCP server over HTTP when it advertises HTTP MCP.
    fn mcp_over_http(&self) -> bool {
        false
    }

    /// `deferMcpTools`: the agent has no tool search of its own, so T3 lists optional tools on
    /// demand.
    fn defer_mcp_tools(&self) -> Option<McpToolExposure> {
        None
    }

    /// `sessionCarriesPullRequestLinking`, read from the agent's `initialize` answer: the
    /// session's system prompt already carries T3's pull request linking, so turns leave it out.
    fn session_carries_pull_request_linking(&self, _initialize: &Value) -> bool {
        false
    }

    /// `supportsImagePrompts`: the agent takes images in a prompt whatever it advertises.
    fn supports_image_prompts(&self) -> bool {
        false
    }

    /// Whether the flavor has `buildAttachmentPrompt` at all.
    fn builds_attachment_prompt(&self) -> bool {
        false
    }

    /// `buildAttachmentPrompt`: the prompt blocks for the message's attachments, in place of
    /// the image blocks.
    fn build_attachment_prompt(
        &self,
        _input: AttachmentPromptInput,
    ) -> BoxFuture<'static, Result<Vec<Value>, String>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    /// `reportsPerTurnPromptUsage`: the prompt's `usage` counts this prompt alone.
    fn reports_per_turn_prompt_usage(&self) -> bool {
        false
    }

    /// `geminiPromptUsage`: `inputTokens` leaves out `cachedReadTokens`, and `outputTokens`
    /// already holds `thoughtTokens`.
    fn gemini_prompt_usage(&self) -> bool {
        false
    }

    /// `executedModel`: the model the agent ran the session's latest reply on, when ACP does not
    /// say. It reads local files and runs as the turn ends, before its end is shown, as
    /// upstream's does.
    fn executed_model(&self, _session_id: &str) -> Option<String> {
        None
    }

    /// `onSessionEvent`: every runtime event of the current agent, with the session's folder.
    fn on_session_event(&self, _event: &RuntimeEvent, _cwd: &str) {}
}

/// `deferMcpTools`'s modes (`McpToolExposureMode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code, reason = "Antigravity's flavor proxies its tools")]
pub(crate) enum McpToolExposure {
    /// `true`: optional tools are listed on demand.
    Deferred,
    /// `"proxy"`: a fixed core set with `tool_search` and `tool_call`, for an agent that freezes
    /// its tools per turn.
    DeferredProxy,
}

impl McpToolExposure {
    /// The mode's name, as the header and the instructions carry it.
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Deferred => "deferred",
            Self::DeferredProxy => "deferred-proxy",
        }
    }
}

/// What `buildAttachmentPrompt` is handed.
#[allow(
    dead_code,
    reason = "Antigravity's flavor builds its own attachment prompt"
)]
pub(crate) struct AttachmentPromptInput {
    /// The message's text, with the attachments' paths.
    pub text: String,
    pub attachments: Vec<Value>,
    pub resolve_attachment_path: AttachmentPath,
    /// The agent's `promptCapabilities`, `Null` before it answered.
    pub prompt_capabilities: Value,
}

/// `postSettleCommandHold`: how long a settled turn waits on a running command with nothing
/// else going on before it completes anyway.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CommandHold {
    pub timeout: Duration,
}

/// What a prompt that looked fine really ended as (`AcpPromptOutcomeFailure | "completed"`).
#[derive(Debug, Clone, PartialEq)]
#[allow(dead_code, reason = "Antigravity's flavor checks outcomes")]
pub(crate) enum PromptOutcome {
    /// The agent had finished the prompt after all.
    Completed,
    /// A failure the clean stop or the silence hid: the agent restarts, and a `broken`
    /// thread's next turn starts a new session.
    Failed {
        failure: Value,
        thread_disposition: String,
    },
}

/// `watchPromptOutcome`'s check, armed before the prompt is sent. It reads local files, so it
/// is called off the session's lock.
pub(crate) trait PromptOutcomeCheck: Send + Sync {
    /// The prompt's real outcome, from its answer; `retired` when the watchdog stopped it.
    /// `None` when nothing was hidden.
    fn check(&self, result: &Value, retired: bool) -> Option<PromptOutcome>;
}

/// The generic flavor (`makeAcpRegistryAdapterV2`'s for a plain agent).
pub(crate) struct Generic;

impl Flavor for Generic {}
