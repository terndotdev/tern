//! What one session keeps, under one lock: the `Ref`s and closure variables of
//! `makeAcpAdapterV2`'s `openSession`, and the active turn (`ActiveAcpTurn`).

use std::collections::{HashMap, HashSet};

use serde_json::{Map, Value};
use tern_server_acp_core::flavor::McpToolExposure;
use tern_server_acp_core::model::{AcpAgentTerminalState, AcpToolCallState, AcpUnreadToolCalls};
use tern_server_acp_core::policy::AcpClientPolicyGrants;
use tern_server_acp_core::rpc::AcpError;
use tern_server_acp_core::runtime::{AcpRuntime, StartResult};
use tokio::sync::{oneshot, watch};
use tokio::time::Instant;

use super::deferred::DetachedTools;
use super::finalize::TurnEnd;
use super::subagents::{Carryover, FinalTranscript, SubagentKey, Subagents, TurnSubagents};
use super::wakes::Wakes;

/// Which of a turn's text streams.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TextKind {
    User,
    Assistant,
    Reasoning,
}

impl TextKind {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Assistant => "assistant",
            Self::Reasoning => "reasoning",
        }
    }
}

/// `ActiveTextSegment`. `serial` stands in for the object identity a delayed flush checks.
#[derive(Debug, Clone)]
pub(crate) struct TextSegment {
    pub serial: u64,
    pub native_item_id: String,
    pub started_at: String,
    pub source_message_id: Option<String>,
    pub text: String,
    pub emitted: bool,
    pub dirty: bool,
    pub final_answer: bool,
}

/// `ActiveTextStream`.
#[derive(Debug, Clone, Default)]
pub(crate) struct TextStream {
    pub current: Option<TextSegment>,
    pub next_segment: u64,
    pub closed_named_segments: HashMap<String, TextSegment>,
}

/// Where a plan first showed, which every later update of it keeps.
#[derive(Debug, Clone)]
pub(crate) struct PlanOrigin {
    pub run_id: Value,
    pub root_node_id: String,
    pub provider_thread_id: String,
    pub provider_turn_id: String,
    pub native_item_id: String,
    pub ordinal: i64,
}

/// A plan the agent reported, by its native id.
#[derive(Debug, Clone)]
pub(crate) struct PlanState {
    pub id: String,
    pub started_at: String,
    pub origin: PlanOrigin,
    pub latest: Option<Map<String, Value>>,
}

/// The tool calls of a turn, in the order they were first seen (a `Map`'s iteration order).
#[derive(Debug, Clone, Default)]
pub(crate) struct Tools {
    order: Vec<String>,
    calls: HashMap<String, AcpToolCallState>,
}

impl Tools {
    pub(crate) fn get(&self, id: &str) -> Option<&AcpToolCallState> {
        self.calls.get(id)
    }

    pub(crate) fn set(&mut self, call: AcpToolCallState) {
        if !self.calls.contains_key(&call.tool_call_id) {
            self.order.push(call.tool_call_id.clone());
        }
        self.calls.insert(call.tool_call_id.clone(), call);
    }

    pub(crate) fn keys(&self) -> impl Iterator<Item = &String> {
        self.order.iter()
    }

    /// The calls, in order, as they are now.
    pub(crate) fn values(&self) -> Vec<AcpToolCallState> {
        self.order
            .iter()
            .filter_map(|id| self.calls.get(id).cloned())
            .collect()
    }
}

/// `ActiveAcpTurn`, for the generic flavor.
#[derive(Debug)]
pub(crate) struct ActiveTurn {
    /// The turn input (`ProviderAdapterV2TurnInput`), as decoded.
    pub input: Value,
    pub provider_turn_id: String,
    pub native_thread_id: String,
    pub native_turn_id: String,
    pub started_at: String,
    pub item_ordinals: HashMap<String, i64>,
    pub user: TextStream,
    pub assistant: TextStream,
    pub reasoning: TextStream,
    pub closing_assistant_segments: Vec<TextSegment>,
    pub context_usage: Value,
    pub native_metadata: Value,
    pub tools: Tools,
    pub tool_updates_skipped: HashMap<String, usize>,
    pub tool_started_at: HashMap<String, String>,
    pub stopped_tool_call_ids: HashSet<String>,
    pub plans: HashMap<String, PlanState>,
    pub interrupted: bool,
    pub finalized: bool,
    pub finalized_status: Option<&'static str>,
    pub prompt_settled: bool,
    pub prompt_sequence: u64,
    /// `outgoingPrompt`: the prompt sent, which a protocol v2 agent echoes back.
    pub outgoing_prompt: Option<Value>,
    pub consumed_prompt_message_id: Option<String>,
    /// `appContextCommittedSequence`: the prompt that last delivered each app context entry.
    pub app_context_committed_sequence: HashMap<String, u64>,
    /// `completed`: set when the turn finalized.
    pub completed: watch::Sender<bool>,
    /// `subagents`, `subagentsBySessionId` and `pendingSubagentNotifications`.
    pub subagents: TurnSubagents,
    /// How the prompt ended, for a turn its background work holds open.
    pub prompt_settled_status: Option<TurnEnd>,
    /// `backgroundFinalizeGeneration`: a deferred finalize armed before the last change is
    /// stale.
    pub background_finalize_generation: u64,
    /// `replyOpen`: the agent is still writing a reply after the prompt ended.
    pub reply_open: bool,
    /// `lastProgressAt`: when the agent last showed it was working.
    pub last_progress_at: Instant,
    /// When the agent last answered, which the notice of its silence counts from: as
    /// `last_progress_at`, except that a text of whitespace alone is no answer.
    pub last_answer_at: Instant,
    /// `unawaitedToolCallIds`: outliving tools the agent chose not to wait for.
    pub unawaited_tool_call_ids: HashSet<String>,
    /// `promptWireSettled`: the agent answered the prompt.
    pub prompt_wire_settled: bool,
    /// `promptUsage`: the prompts' `usage`, summed, for a flavor that reports it per turn.
    pub prompt_usage: Option<Value>,
    /// `appContextOffered`: what the prompts in flight offer of the app context, over what was
    /// delivered.
    pub app_context_offered: Option<HashMap<String, String>>,
    /// `appContextSequence`: counts the prompts that offered app context.
    pub app_context_sequence: u64,
    /// `foregroundIdle`: lets the open prompt's answer go, so a steer's prompt goes out.
    pub release: watch::Sender<bool>,
    /// `outcomeResumed`: the turn already resent its prompt after a hidden failure.
    pub outcome_resumed: bool,
    /// Which watchdog watches the prompt: a steer's replaces the one before.
    pub watchdog_epoch: u64,
    /// `providerRetry`: the provider is retrying after a failure.
    pub provider_retry: Option<ProviderRetry>,
}

/// `providerRetry`: a failure the turn goes on after, and how often.
#[derive(Debug, Clone)]
pub(crate) struct ProviderRetry {
    pub failure: Value,
    pub retry: Value,
    pub started_at: String,
    pub item_ordinal: i64,
}

impl ActiveTurn {
    pub(crate) fn thread_id(&self) -> &str {
        self.input["threadId"].as_str().unwrap_or_default()
    }

    pub(crate) fn run_id(&self) -> &Value {
        &self.input["runId"]
    }

    pub(crate) fn root_node_id(&self) -> &str {
        self.input["rootNodeId"].as_str().unwrap_or_default()
    }

    pub(crate) fn provider_thread(&self) -> &Value {
        &self.input["providerThread"]
    }

    pub(crate) fn provider_thread_id(&self) -> &str {
        self.input["providerThread"]["id"]
            .as_str()
            .unwrap_or_default()
    }

    pub(crate) fn provider_turn_ordinal(&self) -> i64 {
        self.input["providerTurnOrdinal"].as_i64().unwrap_or(0)
    }

    pub(crate) fn runtime_policy(&self) -> &Value {
        &self.input["runtimePolicy"]
    }

    pub(crate) fn stream(&mut self, kind: TextKind) -> &mut TextStream {
        match kind {
            TextKind::User => &mut self.user,
            TextKind::Assistant => &mut self.assistant,
            TextKind::Reasoning => &mut self.reasoning,
        }
    }

    /// `resolveItemOrdinal`.
    pub(crate) fn item_ordinal(&mut self, native_item_id: &str) -> i64 {
        if let Some(ordinal) = self.item_ordinals.get(native_item_id) {
            return *ordinal;
        }
        let ordinal = self.provider_turn_ordinal() * 100 + self.item_ordinals.len() as i64 + 1;
        self.item_ordinals
            .insert(native_item_id.to_owned(), ordinal);
        ordinal
    }
}

/// `TernAcpInstructionState`, owned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InstructionState {
    pub interaction_mode: String,
    pub has_tern_mcp: bool,
    pub has_device_tools: bool,
    pub native_subagents: bool,
    pub tool_exposure: Option<McpToolExposure>,
}

/// `SnapshotMessageState`: the transcript `readThreadSnapshot` returns.
#[derive(Debug, Clone, Default)]
pub(crate) struct Snapshot {
    pub order: Vec<String>,
    pub messages: HashMap<String, Map<String, Value>>,
    pub reasoning_ids: Vec<String>,
    pub loading_role: Option<&'static str>,
    pub loading_message_id: Option<String>,
    pub loading_index: u64,
}

/// What a pending runtime request answers with.
#[derive(Debug)]
pub(crate) enum PendingAnswer {
    Approval(oneshot::Sender<String>),
    UserInput(oneshot::Sender<Option<Value>>),
}

/// `PendingRuntimeRequest`.
#[derive(Debug)]
pub(crate) struct PendingRequest {
    pub generation: u64,
    pub transport_request_id: String,
    pub answer: Option<PendingAnswer>,
    pub runtime_request: Map<String, Value>,
    pub node: Map<String, Value>,
    pub turn_item: Map<String, Value>,
}

/// `nativeResponseAcknowledgements`: whether an answer reached the agent's input.
pub(crate) type Acknowledgement = watch::Sender<Option<Result<(), AcpError>>>;

/// `AcpNativeBuildConfiguration`: the mode and mode options a session had before plan mode.
#[derive(Debug, Clone)]
pub(crate) struct NativeBuild {
    pub mode_id: Option<String>,
    pub options: Vec<(String, String)>,
}

/// A replacement runtime that is starting (`startReplacementAcpRuntime`'s candidate): its
/// session updates wait until it is committed, and its end before then fails the replacement.
pub(crate) struct Candidate {
    pub generation: u64,
    pub staged: Vec<Value>,
    pub terminated: Option<AcpError>,
}

/// Everything a session keeps.
pub(crate) struct State {
    pub item_identity_version: Option<u8>,
    pub runtime: Option<AcpRuntime>,
    /// `runtimeCallbackGeneration`: callbacks of an older runtime are ignored.
    pub generation: u64,
    /// `runtimeCallbackGenerationCounter`: the last generation handed out.
    pub generations: u64,
    pub candidate: Option<Candidate>,
    pub runtime_restart_required: bool,
    /// The models tern listed for the instance when the running agent started.
    pub models_at_start: Vec<String>,
    /// Whether the running agent has had a turn since it started.
    pub had_turn: bool,
    /// The models a newly started agent refused, each with [`Self::models_at_start`] then.
    pub refused_models: HashMap<String, Vec<String>>,
    pub provider_session: Map<String, Value>,
    pub active_turn: Option<ActiveTurn>,
    pub active_session_id: Option<String>,
    pub loading_session_id: Option<String>,
    pub active_setup: Option<StartResult>,
    pub initial_activation_failure: Option<(String, AcpError)>,
    pub latest_runtime_policy: Value,
    pub provider_thread_by_session: HashMap<String, Map<String, Value>>,
    pub plans_by_session: HashMap<String, HashMap<String, PlanState>>,
    pub context_usage_by_session: HashMap<String, Value>,
    pub native_metadata_by_session: HashMap<String, Map<String, Value>>,
    pub active_selection: Option<Value>,
    pub active_interaction_mode: Option<String>,
    pub configured_modes: Vec<(String, String)>,
    pub configured_runtime_mode: Option<String>,
    pub prompt_instruction_states: HashMap<String, InstructionState>,
    pub prompt_runtime_instructions: HashMap<String, String>,
    /// `compactionMarkers`: a fresh number stands in for a new `Symbol()`.
    pub compaction_markers: HashMap<String, u64>,
    pub next_marker: u64,
    pub completed_compaction_ids: HashSet<String>,
    /// `deliveredAppContext`: the app context each session's agent has, by entry key.
    pub delivered_app_context: HashMap<String, HashMap<String, String>>,
    pub advertised_commands: watch::Sender<HashMap<String, HashSet<String>>>,
    pub pending_requests: HashMap<String, PendingRequest>,
    pub acknowledgements: HashMap<String, (u64, Acknowledgement)>,
    pub next_elicitation_ordinal: u64,
    pub snapshot: Snapshot,
    pub agent_terminals: HashMap<String, AcpAgentTerminalState>,
    /// `embeddedTerminalsByToolCallId`: the terminals a tool call's content embeds.
    pub embedded_terminals: HashMap<String, Vec<String>>,
    pub tool_call_ids_by_agent_terminal: HashMap<String, Vec<String>>,
    pub unread_tool_calls: AcpUnreadToolCalls,
    pub policy_grants: AcpClientPolicyGrants,
    pub native_build_configuration: HashMap<String, NativeBuild>,
    /// `lateSessionSetup`: a late `session/load` answer waits until open configured the session.
    pub open_configured: bool,
    pub pending_late_setup: Option<StartResult>,
    pub next_serial: u64,
    pub closed: bool,
    /// Every subagent the agent started that a turn or the carryover still names.
    pub subagents: Subagents,
    /// `carryoverSubagents`.
    pub carryover: Option<Carryover>,
    /// `trailingTranscriptDrains`: subagents whose closing reply is still read.
    pub trailing_transcript_drains: HashSet<SubagentKey>,
    /// Last reads of subagents' transcripts, made off the lock before a change that may end
    /// them (`Session::read_final_transcript_keys`).
    pub final_transcripts: HashMap<SubagentKey, FinalTranscript>,
    /// Files tool calls name, read off the lock before an update (`Session::read_update`).
    pub tool_call_files: HashMap<String, Option<String>>,
    /// `executedModel` of a session, read off the lock before its turn may end
    /// (`Session::read_turn_end`).
    pub executed_model: Option<(String, Option<String>)>,
    /// `detachedUnawaitedTools`: outliving tools a completed turn did not wait for, with the
    /// turn that shows them.
    pub detached_tools: DetachedTools,
    /// The tool calls whose end the agent had not reported when their turn ended, by id, until it
    /// does: they may show as over, but what they run would end with the agent.
    pub outliving_tools: HashSet<String>,
    /// `wakeBuffer`, `continuationRequested`, `continuationGeneration`, `lastTurnRoute`,
    /// `agentRequests` and `turnAttached`.
    pub wakes: Wakes,
    /// `openAgentRequests`: the running agent's requests not answered yet. While one is open,
    /// silence is not the agent's.
    pub open_agent_requests: HashSet<String>,
    /// The pipes the next runtimes run on instead of a process, in tests.
    #[cfg(test)]
    pub test_pipes: Vec<(tokio::io::DuplexStream, tokio::io::DuplexStream)>,
}

impl State {
    /// `allocateRuntimeCallbackGeneration`.
    pub(crate) fn allocate_generation(&mut self) -> u64 {
        self.generations += 1;
        self.generations
    }

    /// Ignores the callbacks of the agent before from now on. Nobody says any more that its
    /// requests were answered, so none of them stays open.
    pub(crate) fn turn_to_generation(&mut self, generation: u64) {
        self.generation = generation;
        self.open_agent_requests.clear();
    }

    pub(crate) fn serial(&mut self) -> u64 {
        self.next_serial += 1;
        self.next_serial
    }
}
