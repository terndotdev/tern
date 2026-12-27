//! What a driver adds to the generic ACP adapter (`AcpAdapterV2Flavor`). The generic flavor,
//! which `acpRegistry` instances run, adds nothing; Antigravity's sets the hooks below. Only the
//! hooks Antigravity or the generic path uses are ported: the ones only the dropped drivers set
//! (`docs/bridge-to-rust.md`, "Decided") are not.
//!
//! The adapter reaches a driver only through [`FlavorDriver`] and [`Flavor`], so neither names
//! the other.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::BoxFuture;
use serde_json::{Map, Value};

use crate::capabilities::acp_provider_capabilities;
use crate::elicitation::{ElicitationQuestionForm, UserInputQuestion};
use crate::errors::Failure;
use crate::model::AcpToolCallState;
use crate::policy::{AcpPermissionDisposition, AcpRuntimePolicy, acp_permission_disposition};
use crate::rpc::AcpError;
use crate::runtime::{AcpRuntime, Options, RuntimeEvent, StartResult};

/// A local instance the Rust adapter runs.
#[derive(Debug, Clone, PartialEq)]
pub struct LocalInstance {
    /// The absolute executable.
    pub command: PathBuf,
    pub args: Vec<String>,
    /// The agent's environment: the server's, with the instance's variables over it.
    pub env: HashMap<String, String>,
    /// `authMethodId`, when set.
    pub auth_method_id: Option<String>,
    /// `customModels`' slugs (`readCustomModelEntries`).
    pub custom_models: Vec<String>,
}

impl LocalInstance {
    /// A saved ACP command names the exact executable the user approved. Never
    /// search PATH or append an extension when starting it.
    pub fn executable(path: &str) -> Option<PathBuf> {
        let path = PathBuf::from(path.trim());
        // Looking up a UNC path can itself authenticate to a different machine.
        if let Some(std::path::Component::Prefix(prefix)) = path.components().next()
            && !matches!(
                prefix.kind(),
                std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_)
            )
        {
            return None;
        }
        (path.is_absolute() && tern_server_paths::programs::runnable(&path)).then_some(path)
    }
}

/// A driver whose instances run on a flavor of its own.
pub trait FlavorDriver: Send + Sync + 'static {
    /// The instance `entry` (a `providerInstances` value of the settings, secrets materialized)
    /// as the adapter runs it, with its flavor, or `None` when it is not this driver's.
    /// `environment` is the one the server's agents start from.
    fn instance(
        &self,
        instance_id: &str,
        entry: &Value,
        environment: &HashMap<String, String>,
    ) -> Option<(LocalInstance, Arc<dyn Flavor>)>;
}

/// An attachment's saved path, when its id resolves inside the attachments folder.
pub type AttachmentPath = Arc<dyn Fn(&Value) -> Option<String> + Send + Sync>;

/// A subagent's status (`AcpAdapterV2SubagentUpdate["status"]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubagentStatus {
    Pending,
    Running,
    Idle,
    Completed,
    Failed,
    Interrupted,
    Cancelled,
}

impl SubagentStatus {
    pub fn as_str(self) -> &'static str {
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
    pub fn is_terminal(self) -> bool {
        !self.blocks_settlement()
    }

    /// `acpSubagentStatusBlocksTurnSettlement`.
    pub fn blocks_settlement(self) -> bool {
        matches!(self, Self::Running | Self::Pending)
    }
}

/// `AcpAdapterV2SubagentUpdate`: a subagent as a tool call of the agent's reports it.
#[derive(Debug, Clone, PartialEq)]
pub struct SubagentUpdate {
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
pub enum TranscriptKind {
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
    pub fn name(&self) -> &'static str {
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
pub struct TranscriptEntry {
    pub item_id: String,
    pub kind: TranscriptKind,
    pub created_at: Option<String>,
    /// Names the transcript an entry came from when one subagent call runs several children.
    pub child_key: Option<String>,
}

/// A sibling subagent of the same root session (`readSubagentTranscript`'s `siblings`).
#[derive(Debug, Clone, PartialEq)]
pub struct Sibling {
    pub native_task_id: String,
    pub title: Option<String>,
    pub prompt: String,
}

/// `readSubagentTranscript`'s input.
#[derive(Debug, Clone, PartialEq)]
pub struct TranscriptRequest {
    pub session_id: String,
    pub native_task_id: String,
    pub child_session_id: Option<String>,
    pub launch_title: Option<String>,
    pub launch_prompt: String,
    pub siblings: Vec<Sibling>,
    pub finalize: bool,
}

/// What `makeRuntime` gives the session: the runtime's options, and what the flavor wraps around
/// its updates.
pub struct FlavorRuntime {
    pub options: Options,
    pub updates: Option<Arc<dyn RuntimeUpdates>>,
}

/// What a flavor's `makeRuntime` wraps around one runtime's `handleSessionUpdate` and
/// `handleReadTextFile`. The session runs both under one lock per runtime, with the projection
/// of what they return, so a served read takes turns with the agent's updates.
pub trait RuntimeUpdates: Send + Sync {
    /// The update the session projects for the agent's `notification`; `None` drops it.
    fn update(&self, notification: Value) -> Option<Value>;

    /// A read of `path` the client served (`served`) or failed: the update it completes, if any.
    fn read_attempted(&self, path: &str, served: bool) -> Option<Value>;
}

/// The flavor's hooks. Every default is the generic flavor's.
pub trait Flavor: Send + Sync + 'static {
    /// `driver`: the driver the sessions report.
    fn driver(&self) -> &'static str {
        "acpRegistry"
    }

    /// `makeRuntime`: the runtime for a new agent, from the generic runtime input, which
    /// spawns the instance's command as it is.
    fn make_runtime(
        &self,
        options: Options,
    ) -> BoxFuture<'static, Result<FlavorRuntime, AcpError>> {
        Box::pin(async move {
            Ok(FlavorRuntime {
                options,
                updates: None,
            })
        })
    }

    /// `requiresSignIn`: an open failure the user's sign-in would fix.
    fn requires_sign_in(&self, _cause: &Failure) -> bool {
        false
    }

    /// `extractSubagentUpdate`: the subagent a tool call starts or reports, if it is one.
    fn extract_subagent_update(&self, _tool_call: &AcpToolCallState) -> Option<SubagentUpdate> {
        None
    }

    /// Whether the flavor reports subagents at all (`flavor.extractSubagentUpdate !== undefined`).
    fn reports_subagents(&self) -> bool {
        false
    }

    /// `normalizeToolCall`, with what it may read of the files the call names.
    fn normalize_tool_call(
        &self,
        tool_call: AcpToolCallState,
        _files: ToolCallFiles<'_>,
    ) -> AcpToolCallState {
        tool_call
    }

    /// The files [`Flavor::normalize_tool_call`] may read for an update's tool calls, read
    /// off the session's lock before the update is projected.
    fn tool_call_files(&self, _notification: &Value) -> Vec<String> {
        Vec::new()
    }

    /// Reads a file [`Flavor::tool_call_files`] names; `None` when it cannot be read. It
    /// reads local files, so it is called off the session's lock.
    fn read_tool_call_file(&self, _path: &str) -> Option<String> {
        None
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

    /// The usage limit an error the agent answered with shows, by its text, as the turn's
    /// failure.
    fn usage_limit(&self, _text: &str) -> Option<Value> {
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

    /// `mcpOverHttp`: the agent gets tern's MCP server over HTTP when it advertises HTTP MCP.
    fn mcp_over_http(&self) -> bool {
        false
    }

    /// `deferMcpTools`: the agent has no tool search of its own, so tern lists optional tools on
    /// demand.
    fn defer_mcp_tools(&self) -> Option<McpToolExposure> {
        None
    }

    /// `sessionCarriesPullRequestLinking`, read from the agent's `initialize` answer: the
    /// session's system prompt already carries tern's pull request linking, so turns leave it out.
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

    /// Whether the flavor has `executedModel` at all; it is then read off the lock before a
    /// turn may end.
    fn reads_executed_model(&self) -> bool {
        false
    }

    /// `onSessionEvent`: every runtime event of the current agent, with the session's folder.
    fn on_session_event(&self, _event: &RuntimeEvent, _cwd: &str) {}

    /// A `start` wrapper's tap on success (Antigravity's `onSessionStarted`): `resumed` when
    /// the session the runtime resumed is the one it started.
    fn on_session_started(&self, _started: &StartResult, _cwd: &str, _resumed: bool) {}

    /// A `start` wrapper's tap on failure.
    fn on_start_failed(&self, _error: &AcpError) {}

    /// Whether the flavor has `applyModelSelection` at all; the session then checks no model
    /// against what the agent advertises.
    fn applies_model_selection(&self) -> bool {
        false
    }

    /// `applyModelSelection`: the flavor sets the selection's model itself, and answers the
    /// model it applied.
    fn apply_model_selection(
        &self,
        _runtime: AcpRuntime,
        _setup: StartResult,
        _selection: Value,
    ) -> BoxFuture<'static, Result<Option<String>, AcpError>> {
        Box::pin(async { Ok(None) })
    }

    /// `sessionModeForPolicy`: the agent's mode for the thread's runtime policy, set before the
    /// mode the user picked.
    fn session_mode_for_policy(&self, _policy: &Value) -> Option<String> {
        None
    }

    /// Whether the flavor has `runtimeModeForSessionMode` at all: its modes are permission
    /// levels.
    fn maps_session_modes(&self) -> bool {
        false
    }

    /// `runtimeModeForSessionMode`: the runtime mode an agent's mode grants. A picked mode it
    /// does not place within the thread's runtime mode is not applied.
    fn runtime_mode_for_session_mode(&self, _mode_id: &str) -> Option<&'static str> {
        None
    }

    /// Whether the flavor has `clientFileSystem.readTextFile`: the agent may ask tern to read
    /// a file.
    fn reads_text_files(&self) -> bool {
        false
    }

    /// `clientFileSystem.readTextFile`, with the session's folder.
    fn read_text_file(
        &self,
        _request: Value,
        _cwd: Option<String>,
    ) -> BoxFuture<'static, Result<Value, AcpError>> {
        Box::pin(async { Err(AcpError::method_not_found("fs/read_text_file")) })
    }

    /// `permissionDisposition`: whether a permission request is allowed, asked or denied.
    fn permission_disposition(
        &self,
        policy: &AcpRuntimePolicy,
        request: &Value,
    ) -> AcpPermissionDisposition {
        acp_permission_disposition(policy, request)
    }

    /// `approvalOptions`: the choices an approval card offers; `None` for the default ones.
    fn approval_options(&self, _request: &Value) -> Option<Vec<Value>> {
        None
    }

    /// The tool of tern's own server an approval is for, as `tern.<tool>`, when the request
    /// names the server.
    fn own_approval_tool(&self, _request: &Value) -> Option<String> {
        None
    }

    /// `extractPermissionQuestion`: a permission request that is a question for the user.
    fn extract_permission_question(&self, _request: &Value) -> Option<PermissionQuestion> {
        None
    }

    /// `extractElicitationForm`: the flavor's own form for an elicitation, which the session
    /// bounds by the schema's `required` list.
    fn extract_elicitation_form(&self, _request: &Value) -> Option<ElicitationQuestionForm> {
        None
    }

    /// `steersWithPrompt`, read from the agent's `initialize` answer: a prompt sent while one is
    /// open steers the turn instead of starting another.
    fn steers_with_prompt(&self, _initialize: &Value) -> bool {
        false
    }
}

/// `extractPermissionQuestion`'s answer: the question, and the permission response the user's
/// answers make (`None` cancels).
pub struct PermissionQuestion {
    pub question: UserInputQuestion,
    pub respond: PermissionRespond,
}

/// What answers a permission question: the permission response for the user's answers.
pub type PermissionRespond = Box<dyn Fn(&Map<String, Value>) -> Option<Value> + Send + Sync>;

/// `deferMcpTools`'s modes (`McpToolExposureMode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpToolExposure {
    /// `true`: optional tools are listed on demand.
    Deferred,
    /// `"proxy"`: a fixed core set with `tool_search` and `tool_call`, for an agent that freezes
    /// its tools per turn.
    DeferredProxy,
}

impl McpToolExposure {
    /// The mode's name, as the header and the instructions carry it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Deferred => "deferred",
            Self::DeferredProxy => "deferred-proxy",
        }
    }
}

/// What `buildAttachmentPrompt` is handed.
pub struct AttachmentPromptInput {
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
pub struct CommandHold {
    pub timeout: Duration,
}

/// What a prompt that looked fine really ended as (`AcpPromptOutcomeFailure | "completed"`).
#[derive(Debug, Clone, PartialEq)]
pub enum PromptOutcome {
    /// The agent had finished the prompt after all.
    Completed,
    /// A failure the clean stop or the silence hid: the agent restarts, and a `broken`
    /// thread's next turn starts a new session.
    Failed {
        failure: Value,
        thread_disposition: String,
        /// `resumeWith`: the session can carry on, so the turn sends this once before it fails.
        resume_with: Option<String>,
    },
}

/// `watchPromptOutcome`'s check, armed before the prompt is sent. It reads local files, so it
/// is called off the session's lock.
pub trait PromptOutcomeCheck: Send + Sync {
    /// The prompt's real outcome, from its answer; `retired` when the watchdog stopped it.
    /// `None` when nothing was hidden.
    fn check(&self, result: &Value, retired: bool) -> Option<PromptOutcome>;
}

/// What [`Flavor::normalize_tool_call`] may read of the files a tool call names.
#[derive(Clone, Copy)]
pub enum ToolCallFiles<'a> {
    /// Only the call's status and subagent are used, which no file changes: nothing is read.
    Unread,
    /// The files read off the lock before the update ([`Flavor::tool_call_files`]).
    Read(&'a HashMap<String, Option<String>>),
}

impl ToolCallFiles<'_> {
    /// The pre-edit contents at `path`, if captured before projection.
    pub fn read(&self, path: &str) -> Option<String> {
        match self {
            Self::Unread => None,
            Self::Read(files) => files.get(path).cloned().flatten(),
        }
    }
}

/// The generic flavor (`makeAcpRegistryAdapterV2`'s for a plain agent).
pub struct Generic;

impl Flavor for Generic {}
