//! A turn whose prompt ended with work still running (`deferFinalizeForBackgroundWork`): it
//! stays open while a tool that outlives the prompt runs, a subagent works or the agent's reply
//! goes on, and completes once things have been quiet for a while (`scheduleDeferredFinalize`).
//!
//! The flavor's file reads (`hasPendingReply`, `subagentsOutlivingPrompt`) run off the lock,
//! so the turn is checked again once they return.

use std::collections::HashMap;
use std::time::Duration;

use serde_json::{Value, json};
use tern_server_acp_core::flavor::SubagentStatus;
use tern_server_acp_core::model::{
    AcpParsedSessionEvent, AcpToolCallState, parse_session_update_event,
};
use tern_server_provider::AdapterError;
use tern_server_provider::failure::{ProviderFailureInput, make_provider_failure};

use super::Session;
use super::finalize::{FinalizeOptions, TurnEnd};
use super::silence::is_blank_text;
use super::state::{ActiveTurn, State};
use crate::tool_item::{ProjectedToolStatus, tool_status};

/// `ACP_DEFERRED_FINALIZE_DEBOUNCE`.
const DEFERRED_FINALIZE_DEBOUNCE: Duration = Duration::from_millis(3000);
/// `ACP_OPEN_REPLY_QUIET_LIMIT`: how long a reply the agent started itself may stay silent.
const OPEN_REPLY_QUIET_LIMIT: Duration = Duration::from_secs(120);
/// `endedDetachedBackgroundCommandLimit`: ended detached tools kept for late updates.
const ENDED_DETACHED_LIMIT: usize = 16;

/// `ACP_PROMPT_ACTIVITY_UPDATES`: the updates that show the agent working.
const PROMPT_ACTIVITY_UPDATES: [&str; 14] = [
    "agent_message",
    "agent_message_chunk",
    "agent_thought",
    "agent_thought_chunk",
    "tool_call",
    "tool_call_update",
    "tool_call_content_chunk",
    "terminal_output_chunk",
    "terminal_update",
    "plan",
    "plan_update",
    "plan_removed",
    "compaction_update",
    "compaction_summary_chunk",
];

/// `detachedUnawaitedTools`: tools a completed turn did not wait for, by call id, with the
/// turn that shows them, in the order they were detached.
#[derive(Debug, Default)]
pub(crate) struct DetachedTools {
    tools: Vec<(String, String)>,
    turns: HashMap<String, ActiveTurn>,
}

impl DetachedTools {
    fn owner(&self, tool_call_id: &str) -> Option<&str> {
        self.tools
            .iter()
            .find(|(id, _)| id == tool_call_id)
            .map(|(_, turn)| turn.as_str())
    }

    fn is_running(turn: &ActiveTurn, tool_call_id: &str) -> bool {
        turn.tools.get(tool_call_id).is_some_and(|tool| {
            matches!(
                tool_status(tool.status),
                ProjectedToolStatus::Pending | ProjectedToolStatus::Running
            )
        })
    }

    /// Keeps the turn's unawaited tools, then drops all but the last ended ones, and the turns
    /// no tool names any more.
    fn detach(&mut self, turn: ActiveTurn) {
        let provider_turn_id = turn.provider_turn_id.clone();
        for tool_call_id in &turn.unawaited_tool_call_ids {
            if turn.tools.get(tool_call_id).is_none() {
                continue;
            }
            self.tools.retain(|(id, _)| id != tool_call_id);
            self.tools
                .push((tool_call_id.clone(), provider_turn_id.clone()));
        }
        self.turns.insert(provider_turn_id, turn);
        let ended: Vec<String> = self
            .tools
            .iter()
            .filter(|(id, owner)| {
                self.turns
                    .get(owner)
                    .is_none_or(|turn| !Self::is_running(turn, id))
            })
            .map(|(id, _)| id.clone())
            .collect();
        let excess = ended.len().saturating_sub(ENDED_DETACHED_LIMIT);
        for id in &ended[..excess] {
            self.tools.retain(|(tool, _)| tool != id);
        }
        let named: std::collections::HashSet<&String> =
            self.tools.iter().map(|(_, owner)| owner).collect();
        self.turns.retain(|id, _| named.contains(id));
    }
}

impl Session {
    /// `defersFinalizeForBackgroundWork`, as the running agent negotiated it.
    pub(crate) fn defers_finalize(&self, state: &State) -> bool {
        state.active_setup.as_ref().is_some_and(|setup| {
            self.flavor
                .defers_finalize_for_background_work(&setup.initialize_result)
        })
    }

    /// `hasDeferredBackgroundWork`: what holds a settled turn open. `ignore` leaves out tools
    /// the caller already counts.
    pub(crate) fn has_deferred_background_work(
        &self,
        state: &State,
        ignore: Option<&dyn Fn(&AcpToolCallState) -> bool>,
    ) -> bool {
        if self.wakes_on_detached_request(state) && state.wakes.agent_requests > 0 {
            return true;
        }
        let Some(turn) = state.active_turn.as_ref() else {
            return false;
        };
        if self.flavor.has_outliving_tools() {
            // A tool that never started has nothing to report later.
            let held = turn.tools.values().iter().any(|tool| {
                !ignore.is_some_and(|ignore| ignore(tool))
                    && tool_status(tool.status) == ProjectedToolStatus::Running
                    && !turn.unawaited_tool_call_ids.contains(&tool.tool_call_id)
                    && self.flavor.tool_outlives_prompt(tool)
            });
            if held {
                return true;
            }
        }
        // `finalizeTurn` idles these subagents, so waiting on them would never settle.
        if self.flavor.subagents_idle_on_turn_completion()
            && !self.flavor.reports_subagents_at_work()
        {
            return false;
        }
        turn.subagents.keys().into_iter().any(|key| {
            state
                .subagents
                .get(key)
                .is_some_and(|subagent| subagent.task.status.blocks_settlement())
        })
    }

    /// `hasSurvivingBackgroundWork`: subagents of a failed turn that go on reporting to it.
    pub(crate) fn has_surviving_background_work(&self, state: &State) -> bool {
        let Some(turn) = state.active_turn.as_ref() else {
            return false;
        };
        turn.subagents.keys().into_iter().any(|key| {
            state
                .subagents
                .get(key)
                .is_some_and(|subagent| subagent.task.status.blocks_settlement())
        })
    }

    /// `idleReportedSubagents`: asks the flavor, off the lock, which of the turn's running
    /// subagents still work, and idles the rest.
    pub(crate) async fn idle_reported_subagents(&self, provider_turn_id: &str) {
        if !self.flavor.reports_subagents_at_work() {
            return;
        }
        let (session_id, asked) = {
            let state = self.lock();
            let Some(turn) = state
                .active_turn
                .as_ref()
                .filter(|turn| turn.provider_turn_id == provider_turn_id && !turn.finalized)
            else {
                return;
            };
            let asked: Vec<String> = turn
                .subagents
                .keys()
                .into_iter()
                .filter_map(|key| state.subagents.get(key))
                .filter(|subagent| subagent.task.status.blocks_settlement())
                .map(|subagent| subagent.task.native_task_id.clone())
                .collect();
            (turn.native_thread_id.clone(), asked)
        };
        if asked.is_empty() {
            return;
        }
        let flavor = self.flavor.clone();
        let question = asked.clone();
        let at_work = tokio::task::spawn_blocking(move || {
            flavor.subagents_outliving_prompt(&session_id, &question)
        })
        .await
        .ok()
        .flatten();
        // A read that failed says nothing about who still works.
        let Some(at_work) = at_work else {
            return;
        };
        // The subagents that go idle read their last transcripts off the lock first.
        let _reads = self
            .read_subagent_ends(|state| {
                let Some(turn) = state.active_turn.as_ref() else {
                    return Vec::new();
                };
                asked
                    .iter()
                    .filter(|task| !at_work.contains(task))
                    .filter_map(|task| turn.subagents.by_task.get(task).copied())
                    .collect()
            })
            .await;
        let mut state = self.lock();
        let Some(turn) = state
            .active_turn
            .as_ref()
            .filter(|turn| turn.provider_turn_id == provider_turn_id && !turn.finalized)
        else {
            return;
        };
        let keys: Vec<_> = asked
            .iter()
            .filter(|task| !at_work.contains(task))
            .filter_map(|task| turn.subagents.by_task.get(task).copied())
            .collect();
        for key in keys {
            let Some(subagent) = state.subagents.get(key) else {
                continue;
            };
            if !subagent.task.status.blocks_settlement() {
                continue;
            }
            let mut update = subagent.update_of(SubagentStatus::Idle, None);
            update.suppress_normal_tool = None;
            self.emit_subagent(&mut state, update);
        }
    }

    /// The agent's reply ended (`replyEndsWithUsageUpdate`): subagents no longer at work go
    /// idle, then the turn may complete.
    pub(crate) fn reply_ended(&self, state: &mut State) {
        let Some(turn) = state.active_turn.as_mut() else {
            return;
        };
        turn.reply_open = false;
        if !self.flavor.reports_subagents_at_work() {
            self.rearm_deferred_finalize(state);
            return;
        }
        let provider_turn_id = turn.provider_turn_id.clone();
        let Some(session) = self.me.upgrade() else {
            return;
        };
        tokio::spawn(async move {
            session.idle_reported_subagents(&provider_turn_id).await;
            session.rearm_deferred_finalize(&mut session.lock());
        });
    }

    /// `rearmDeferredFinalize`: a settled turn nothing holds any more completes after a quiet
    /// spell.
    pub(crate) fn rearm_deferred_finalize(&self, state: &mut State) {
        if !self.defers_finalize(state) {
            return;
        }
        let Some(turn) = state.active_turn.as_ref() else {
            return;
        };
        if !turn.prompt_settled || turn.finalized {
            return;
        }
        if self.has_deferred_background_work(state, None) {
            return;
        }
        self.schedule_deferred_finalize(state);
    }

    /// `scheduleDeferredFinalize`: completes the settled turn after the debounce, unless
    /// something changed meanwhile or the agent still writes a reply.
    pub(crate) fn schedule_deferred_finalize(&self, state: &mut State) {
        if !self.defers_finalize(state) || self.has_deferred_background_work(state, None) {
            return;
        }
        let Some(turn) = state.active_turn.as_mut() else {
            return;
        };
        if !turn.prompt_settled || turn.finalized || turn.interrupted {
            return;
        }
        turn.background_finalize_generation += 1;
        let generation = turn.background_finalize_generation;
        let provider_turn_id = turn.provider_turn_id.clone();
        let session_id = turn.native_thread_id.clone();
        let reply_open = turn.reply_open;
        let debounce = if reply_open {
            OPEN_REPLY_QUIET_LIMIT
        } else {
            DEFERRED_FINALIZE_DEBOUNCE
        };
        let Some(session) = self.me.upgrade() else {
            return;
        };
        tokio::spawn(async move {
            tokio::time::sleep(debounce).await;
            if !session.still_deferred(&session.lock(), &provider_turn_id, generation) {
                return;
            }
            let pending_reply = if reply_open {
                false
            } else {
                session.pending_reply(&session_id).await
            };
            let _reads = session.read_turn_end().await;
            let mut state = session.lock();
            if !session.still_deferred(&state, &provider_turn_id, generation) {
                return;
            }
            if pending_reply {
                if let Some(turn) = state.active_turn.as_mut() {
                    turn.reply_open = true;
                }
                session.schedule_deferred_finalize(&mut state);
                return;
            }
            let status = state
                .active_turn
                .as_ref()
                .and_then(|turn| turn.prompt_settled_status)
                .unwrap_or(TurnEnd::Completed);
            session.finalize_turn(&mut state, status, None);
        });
    }

    /// Whether the deferred finalize armed as `generation` still stands.
    fn still_deferred(&self, state: &State, provider_turn_id: &str, generation: u64) -> bool {
        state.active_turn.as_ref().is_some_and(|turn| {
            turn.provider_turn_id == provider_turn_id
                && !turn.finalized
                && !turn.interrupted
                && turn.background_finalize_generation == generation
        }) && !self.has_deferred_background_work(state, None)
    }

    /// `hasPendingReply`, read off the lock; false when the flavor cannot tell.
    pub(crate) async fn pending_reply(&self, session_id: &str) -> bool {
        let flavor = self.flavor.clone();
        let session_id = session_id.to_owned();
        tokio::task::spawn_blocking(move || flavor.has_pending_reply(&session_id))
            .await
            .ok()
            .flatten()
            .unwrap_or(false)
    }

    /// `schedulePostSettleHoldExpiry`: a settled turn that only running commands hold
    /// completes once the agent has been quiet for the hold's timeout.
    pub(crate) fn schedule_post_settle_hold_expiry(&self, state: &State) {
        let Some(hold) = self.flavor.post_settle_command_hold() else {
            return;
        };
        let Some(turn) = state.active_turn.as_ref() else {
            return;
        };
        if !turn.prompt_settled || turn.finalized {
            return;
        }
        let provider_turn_id = turn.provider_turn_id.clone();
        let Some(session) = self.me.upgrade() else {
            return;
        };
        let mut quiet_since = tokio::time::Instant::now();
        // Armed even without a command yet: a pending reply can still start one.
        tokio::spawn(async move {
            let mut waited = false;
            loop {
                // The turn's end may end its subagents, whose last transcripts are read off
                // the lock once a wait is over.
                let reads = if waited {
                    Some(session.read_turn_end().await)
                } else {
                    None
                };
                let deadline = {
                    let mut state = session.lock();
                    let Some(turn) = state.active_turn.as_ref().filter(|turn| {
                        turn.provider_turn_id == provider_turn_id && !turn.finalized
                    }) else {
                        return;
                    };
                    quiet_since = quiet_since.max(turn.last_progress_at);
                    let now = tokio::time::Instant::now();
                    let deadline = quiet_since + hold.timeout;
                    if deadline <= now {
                        let flavor = session.flavor.clone();
                        let running_command = move |tool: &AcpToolCallState| {
                            tool_status(tool.status) == ProjectedToolStatus::Running
                                && flavor.is_held_command(tool)
                        };
                        let status = turn.prompt_settled_status.unwrap_or(TurnEnd::Completed);
                        let commands_run = turn.tools.values().iter().any(&running_command);
                        if commands_run
                            && !session.has_deferred_background_work(&state, Some(&running_command))
                        {
                            session.finalize_turn(&mut state, status, None);
                            return;
                        }
                        // Something else still holds the turn; count silence again once it
                        // clears.
                        quiet_since = now;
                        continue;
                    }
                    deadline
                };
                drop(reads);
                tokio::time::sleep_until(deadline).await;
                waited = true;
            }
        });
    }

    /// `notePromptProgress`: the agent showed it works on the turn, its own session or a
    /// subagent's. Every flavor notes it, unlike upstream's, as the notice of a silent agent
    /// goes by it.
    pub(crate) fn note_prompt_progress(&self, state: &mut State, notification: Option<&Value>) {
        if let Some(notification) = notification {
            let kind = notification["update"]["sessionUpdate"]
                .as_str()
                .unwrap_or_default();
            if !PROMPT_ACTIVITY_UPDATES.contains(&kind) {
                return;
            }
        }
        let Some(turn) = state.active_turn.as_mut() else {
            return;
        };
        if let Some(notification) = notification {
            let session_id = notification["sessionId"].as_str().unwrap_or_default();
            if session_id != turn.native_thread_id
                && !turn.subagents.by_session.contains_key(session_id)
            {
                return;
            }
        }
        turn.last_progress_at = tokio::time::Instant::now();
        if !notification.is_some_and(|notification| is_blank_text(&notification["update"])) {
            self.note_answer(state);
        }
    }

    /// `awaitBackgroundTasks`: the agent waits again for the outliving tools running on the
    /// thread, or stops waiting for them. Their calls carry no task id, so any id matches while
    /// one runs.
    pub(crate) fn await_background_tasks(&self, input: &Value) -> Result<Value, AdapterError> {
        let task_ids: Vec<String> = {
            let mut seen = Vec::new();
            for id in input["taskIds"].as_array().into_iter().flatten() {
                if let Some(id) = id.as_str()
                    && !seen.iter().any(|seen: &String| seen == id)
                {
                    seen.push(id.to_owned());
                }
            }
            seen
        };
        let awaited = input["awaited"].as_bool().unwrap_or(false);
        let native_id = input["providerThread"]["nativeThreadRef"]["nativeId"].as_str();
        let unmatched = Ok(json!({ "matched": [] }));
        let mut state = self.lock();
        if !self.flavor.has_outliving_tools() || !self.defers_finalize(&state) {
            return unmatched;
        }
        let Some(turn) = state.active_turn.as_mut() else {
            return unmatched;
        };
        if turn.finalized || Some(turn.native_thread_id.as_str()) != native_id {
            return unmatched;
        }
        let running: Vec<String> = turn
            .tools
            .values()
            .into_iter()
            .filter(|tool| {
                tool_status(tool.status) == ProjectedToolStatus::Running
                    && self.flavor.tool_outlives_prompt(tool)
            })
            .map(|tool| tool.tool_call_id.clone())
            .collect();
        if awaited {
            if running.is_empty() {
                return unmatched;
            }
            for id in &running {
                turn.unawaited_tool_call_ids.remove(id);
            }
            return Ok(json!({ "matched": task_ids }));
        }
        let held: Vec<String> = running
            .into_iter()
            .filter(|id| !turn.unawaited_tool_call_ids.contains(id))
            .collect();
        if held.is_empty() {
            return unmatched;
        }
        turn.unawaited_tool_call_ids.extend(held);
        self.rearm_deferred_finalize(&mut state);
        Ok(json!({ "matched": task_ids }))
    }

    /// The tools a completed turn did not wait for go on showing in it (`detachBackgroundCommands`'
    /// unawaited half).
    pub(crate) fn detach_unawaited_tools(&self, state: &mut State, turn: ActiveTurn) {
        if turn.unawaited_tool_call_ids.is_empty() {
            return;
        }
        state.detached_tools.detach(turn);
    }

    /// `projectDetachedUnawaitedTool`: a late update of a tool a completed turn did not wait
    /// for shows in that turn. True when it was one.
    pub(crate) fn project_detached_unawaited_tool(
        &self,
        state: &mut State,
        notification: &Value,
    ) -> bool {
        // matches upstream on purpose (`projectDetachedUnawaitedTool` takes tool calls and
        // their updates only, not content chunks), revisit after the 18k switch.
        let kind = notification["update"]["sessionUpdate"].as_str();
        if !matches!(kind, Some("tool_call" | "tool_call_update")) {
            return false;
        }
        let tool_call_id = notification["update"]["toolCallId"]
            .as_str()
            .unwrap_or_default();
        if state
            .active_turn
            .as_ref()
            .is_some_and(|turn| turn.tools.get(tool_call_id).is_some())
        {
            return false;
        }
        if notification["sessionId"].as_str() != state.active_session_id.as_deref() {
            return false;
        }
        let Some(owner) = state.detached_tools.owner(tool_call_id).map(str::to_owned) else {
            return false;
        };
        for event in parse_session_update_event(notification).events {
            if let AcpParsedSessionEvent::ToolCallUpdated { tool_call, .. } = event {
                self.emit_tool_in_detached(state, &owner, tool_call, None);
            }
        }
        true
    }

    /// `emitTool` on a turn that ended: the turn stands in as the active one meanwhile.
    fn emit_tool_in_detached(
        &self,
        state: &mut State,
        owner: &str,
        tool_call: AcpToolCallState,
        projected: Option<ProjectedToolStatus>,
    ) {
        let Some(turn) = state.detached_tools.turns.remove(owner) else {
            return;
        };
        let active = state.active_turn.replace(turn);
        self.emit_tool(state, tool_call, projected);
        let turn = std::mem::replace(&mut state.active_turn, active);
        if let Some(turn) = turn {
            state.detached_tools.turns.insert(owner.to_owned(), turn);
        }
    }

    /// `failReleasedTools`: tools no turn waits for die with their agent.
    pub(crate) fn fail_released_tools(&self, state: &mut State) {
        let detached: Vec<(String, String)> = std::mem::take(&mut state.detached_tools.tools);
        for (tool_call_id, owner) in &detached {
            let running = state
                .detached_tools
                .turns
                .get(owner)
                .is_some_and(|turn| DetachedTools::is_running(turn, tool_call_id));
            if running
                && let Some(tool) = state
                    .detached_tools
                    .turns
                    .get(owner)
                    .and_then(|turn| turn.tools.get(tool_call_id).cloned())
            {
                self.emit_tool_in_detached(state, owner, tool, Some(ProjectedToolStatus::Failed));
            }
        }
        state.detached_tools.turns.clear();
        let Some(turn) = state.active_turn.as_ref() else {
            return;
        };
        let released: Vec<AcpToolCallState> = turn
            .unawaited_tool_call_ids
            .iter()
            .filter(|id| DetachedTools::is_running(turn, id))
            .filter_map(|id| turn.tools.get(id).cloned())
            .collect();
        for tool in released {
            self.emit_tool(state, tool, Some(ProjectedToolStatus::Failed));
        }
    }

    /// `handleRuntimeTerminationAtGeneration`'s held turn: the agent ended after the prompt,
    /// so nothing else fails the turn its work held open.
    pub(crate) fn runtime_terminated(&self, state: &mut State) {
        self.fail_released_tools(state);
        if !self.flavor.has_outliving_tools() {
            return;
        }
        let held = state
            .active_turn
            .as_ref()
            .is_some_and(|turn| turn.prompt_settled && !turn.finalized)
            && (state
                .active_turn
                .as_ref()
                .is_some_and(|turn| turn.reply_open)
                || self.has_deferred_background_work(state, None));
        if !held {
            return;
        }
        // A deferred finalize must not complete the turn before it is failed.
        if let Some(turn) = state.active_turn.as_mut() {
            turn.background_finalize_generation += 1;
        }
        self.cancel_pending_runtime_requests(state);
        let open: Vec<AcpToolCallState> = state
            .active_turn
            .as_ref()
            .map(|turn| {
                turn.tools
                    .values()
                    .into_iter()
                    .filter(|tool| {
                        matches!(
                            tool_status(tool.status),
                            ProjectedToolStatus::Pending
                                | ProjectedToolStatus::Running
                                | ProjectedToolStatus::Waiting
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();
        for tool in open {
            self.emit_tool(state, tool, Some(ProjectedToolStatus::Failed));
        }
        let failure = make_provider_failure(&ProviderFailureInput {
            class: Some("transport_error"),
            ..ProviderFailureInput::default()
        });
        self.finalize_turn_with(
            state,
            TurnEnd::Failed,
            Some(failure),
            FinalizeOptions::default(),
        );
    }
}
