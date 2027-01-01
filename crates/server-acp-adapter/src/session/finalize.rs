//! A turn's end (`finalizeTurn`): the items it leaves open are settled, its text closes, and the
//! provider turn, the provider thread and the terminal event go out.

use serde_json::{Map, Value, json};
use tern_server_acp_core::flavor::SubagentStatus;
use tern_server_provider::event::{ProviderEvent, SelectionChange, TurnTerminal};
use tern_server_provider::failure::terminal_failure;
use tern_server_provider::ids;

use super::state::{ActiveTurn, State};
use super::{Session, native_ref, now};
use crate::schema;
use crate::schema::object;
use crate::tool_item::{ProjectedToolStatus, tool_status};
use crate::usage::acp_per_turn_prompt_usage;

/// How a turn ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TurnEnd {
    Completed,
    Interrupted,
    Failed,
    Cancelled,
}

/// What else a turn's end says (`finalizeTurn`'s options).
#[derive(Debug, Clone, Default)]
pub(crate) struct FinalizeOptions {
    /// `childTurnsContinue`: the agent survived a failed turn, so its subagents go on.
    pub child_turns_continue: bool,
    /// `threadDisposition`, when not `reusable`: a `broken` thread's next turn starts a new
    /// session.
    pub thread_disposition: Option<String>,
}

impl TurnEnd {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Interrupted => "interrupted",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }
}

/// `isCompactionMessage`.
pub(crate) fn is_compaction_message(message: &Value) -> bool {
    message["text"].as_str().map(str::trim) == Some("/compact") && no_attachments(message)
}

/// `isCompactCommand`: `/compact`, maybe followed by instructions.
fn is_compact_command(message: &Value) -> bool {
    let text = message["text"].as_str().unwrap_or_default().trim();
    let rest = text.strip_prefix("/compact");
    rest.is_some_and(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
        && no_attachments(message)
}

fn no_attachments(message: &Value) -> bool {
    message["attachments"]
        .as_array()
        .is_none_or(|attachments| attachments.is_empty())
}

/// `providerTurnPayload`. `gemini` reads the prompts' usage as `geminiPromptUsage` says.
pub(crate) fn provider_turn_payload(
    driver: &str,
    turn: &ActiveTurn,
    status: &str,
    completed_at: Option<&str>,
    gemini: bool,
) -> Map<String, Value> {
    let mut payload = object(json!({
        "id": turn.provider_turn_id,
        "providerThreadId": turn.provider_thread_id(),
        "nodeId": turn.root_node_id(),
        "runAttemptId": turn.input.get("attemptId").cloned().unwrap_or(Value::Null),
        "nativeTurnRef": native_ref(driver, &turn.native_turn_id, "weak"),
        "ordinal": turn.provider_turn_ordinal(),
        "status": status,
        "startedAt": turn.started_at,
        "completedAt": completed_at,
    }));
    if status != "running" && status != "pending" {
        // Only a flavor that declares per-turn counters summed any.
        payload.insert(
            "turnTokenUsage".into(),
            acp_per_turn_prompt_usage(
                turn.prompt_usage.as_ref(),
                !turn.subagents.by_task.is_empty(),
                status,
                gemini,
            ),
        );
    }
    payload
}

impl Session {
    /// `terminalizeOpenForegroundTools`: tools still pending or running end as `status`.
    pub(crate) fn terminalize_open_foreground_tools(
        &self,
        state: &mut State,
        status: ProjectedToolStatus,
        unstarted_only: bool,
    ) {
        let (tools, unawaited) = match state.active_turn.as_ref() {
            Some(turn) => (turn.tools.values(), turn.unawaited_tool_call_ids.clone()),
            None => return,
        };
        for tool in tools {
            // A tool the agent let go of runs on after the turn: it is detached, not completed.
            if status == ProjectedToolStatus::Completed && unawaited.contains(&tool.tool_call_id) {
                continue;
            }
            let projected = tool_status(tool.status);
            // `acpCompletedTurnShouldTerminalizeTool`: a subagent's call ends with the subagent.
            if (projected != ProjectedToolStatus::Pending
                && projected != ProjectedToolStatus::Running)
                || self.subagent_update(&tool).is_some()
            {
                continue;
            }
            if unstarted_only && projected != ProjectedToolStatus::Pending {
                continue;
            }
            self.emit_tool(state, tool, Some(status));
        }
    }

    /// `terminalizeOpenRunOwnedItems`: what a Stop leaves open is interrupted.
    fn terminalize_open_run_owned_items(&self, state: &mut State) {
        let tools = match state.active_turn.as_ref() {
            Some(turn) => turn.tools.values(),
            None => return,
        };
        for tool in tools {
            if matches!(
                tool_status(tool.status),
                ProjectedToolStatus::Pending
                    | ProjectedToolStatus::Running
                    | ProjectedToolStatus::Waiting
            ) {
                self.emit_tool(state, tool, Some(ProjectedToolStatus::Interrupted));
            }
        }
    }

    /// `reportAgentModeChanges`: mode options the agent changed on its own since they were set.
    fn report_agent_mode_changes(&self, state: &mut State, thread_id: &str) {
        let Some(selection) = state.active_selection.clone() else {
            return;
        };
        let Some(options) = selection["options"].as_array() else {
            return;
        };
        let live = self.read_modes(state);
        let configured = state.configured_modes.clone();
        let mut changes = Vec::new();
        let options: Vec<Value> = options
            .iter()
            .map(|option| {
                let id = option["id"].as_str().unwrap_or_default();
                let value = live.iter().find(|(key, _)| key == id).map(|(_, v)| v);
                let configured = configured.iter().find(|(key, _)| key == id).map(|(_, v)| v);
                match (value, option["value"].as_str()) {
                    (Some(value), Some(selected))
                        if Some(value) != configured && value != selected =>
                    {
                        changes.push(SelectionChange {
                            id: id.to_owned(),
                            from: selected.to_owned(),
                            to: value.clone(),
                        });
                        let mut option = option.clone();
                        option["value"] = json!(value);
                        option
                    }
                    _ => option.clone(),
                }
            })
            .collect();
        if changes.is_empty() {
            return;
        }
        let mut selection = selection;
        selection["options"] = json!(options);
        let instance_id = selection["instanceId"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        state.active_selection = Some(selection);
        state.configured_modes = live;
        self.emit(ProviderEvent::ThreadModelSelectionUpdated {
            driver: self.driver.into(),
            thread_id: thread_id.to_owned(),
            instance_id,
            changes,
        });
    }

    /// `finalizeTurn` for the active turn.
    pub(crate) fn finalize_turn(&self, state: &mut State, status: TurnEnd, failure: Option<Value>) {
        self.finalize_turn_with(state, status, failure, FinalizeOptions::default());
    }

    /// [`Self::finalize_turn`], with what else the end says.
    pub(crate) fn finalize_turn_with(
        &self,
        state: &mut State,
        status: TurnEnd,
        failure: Option<Value>,
        options: FinalizeOptions,
    ) {
        let Some(turn) = state.active_turn.as_mut() else {
            return;
        };
        if turn.finalized {
            return;
        }
        let settled = if turn.interrupted {
            TurnEnd::Interrupted
        } else {
            status
        };
        turn.finalized_status = Some(settled.as_str());
        turn.finalized = true;
        self.report_silence(state, None);
        // matches upstream on purpose (`finalizeTurn` settles them before `childTurnsContinue`
        // is read), revisit after the 18k switch: a failed turn fails its children too.
        if self.flavor.subagents_idle_on_turn_completion() {
            let status = match settled {
                TurnEnd::Completed => SubagentStatus::Idle,
                TurnEnd::Interrupted => SubagentStatus::Interrupted,
                TurnEnd::Failed => SubagentStatus::Failed,
                TurnEnd::Cancelled => SubagentStatus::Cancelled,
            };
            self.settle_turn_subagents(state, status);
        }
        match settled {
            TurnEnd::Completed => {
                self.terminalize_open_foreground_tools(state, ProjectedToolStatus::Completed, false)
            }
            TurnEnd::Interrupted => self.terminalize_open_run_owned_items(state),
            _ => {}
        }
        self.close_text_streams(state);
        if settled == TurnEnd::Completed {
            self.mark_closing_assistant_segments(state);
        }
        // Ingestion may stop at the turn's end, before a delayed flush would run.
        self.flush_turn_subagents(state);
        if settled != TurnEnd::Failed {
            self.emit_provider_retry(state, settled.as_str());
        }
        let Some(turn) = state.active_turn.as_ref() else {
            return;
        };
        let message = turn.input["message"].clone();
        let session_id = turn.native_thread_id.clone();
        if is_compact_command(&message) && settled == TurnEnd::Completed {
            self.mark_session_compacted(state, &session_id, None);
        }
        let now = now();
        let Some(turn) = state.active_turn.as_mut() else {
            return;
        };
        if is_compaction_message(&message)
            && settled == TurnEnd::Completed
            && !turn
                .tools
                .keys()
                .any(|id| id.starts_with("acp-compaction:"))
        {
            turn.context_usage = Value::Null;
            let native_item_id = format!("{}:compaction", turn.native_turn_id);
            let ordinal = turn.item_ordinal(&native_item_id);
            let item = object(json!({
                "id": ids::provider_item(self.driver, &native_item_id),
                "threadId": turn.thread_id(),
                "runId": turn.run_id(),
                "nodeId": turn.root_node_id(),
                "providerThreadId": turn.provider_thread_id(),
                "providerTurnId": turn.provider_turn_id,
                "nativeItemRef": self.native_ref(&native_item_id, "weak"),
                "parentItemId": null,
                "ordinal": ordinal,
                "type": "compaction",
                "driver": self.driver,
                "status": "completed",
                "title": "Context compacted",
                "startedAt": turn.started_at,
                "completedAt": now,
                "updatedAt": now,
            }));
            state.context_usage_by_session.remove(&session_id);
            self.emit_turn_item(&item);
        }
        let thread_id = self.active_thread_id(state);
        self.report_agent_mode_changes(state, &thread_id);
        // Subagents still working go on past the turn (`carryoverSubagents`).
        self.carry_over_subagents(
            state,
            settled == TurnEnd::Completed || options.child_turns_continue,
        );
        // A Stop's cancel ends the tools with the turn, and a Stop that sends none notes them itself.
        if settled != TurnEnd::Interrupted {
            self.note_outliving_tools(state, settled == TurnEnd::Completed);
        }
        let Some(mut turn) = state.active_turn.take() else {
            return;
        };
        let mut provider_turn = provider_turn_payload(
            self.driver,
            &turn,
            settled.as_str(),
            Some(&now),
            self.flavor.gemini_prompt_usage(),
        );
        if let Some(model) = self.executed_model(state, &turn.native_thread_id) {
            if let Some(usage) = provider_turn
                .get_mut("turnTokenUsage")
                .and_then(Value::as_object_mut)
            {
                usage.insert("models".into(), json!([model]));
            }
            provider_turn.insert("model".into(), json!(model));
        }
        self.emit(ProviderEvent::ProviderTurnUpdated {
            driver: self.driver.into(),
            thread_id: Some(turn.thread_id().to_owned()),
            provider_turn,
            retained_runtime_request_ids: None,
        });
        let run_ordinal = turn.input["runOrdinal"].clone();
        let mut thread = turn
            .provider_thread()
            .as_object()
            .cloned()
            .unwrap_or_default();
        thread.insert("providerSessionId".into(), json!(self.provider_session_id));
        thread.insert("status".into(), json!("active"));
        thread.insert("lastRunOrdinal".into(), run_ordinal.clone());
        if thread.get("firstRunOrdinal").is_none_or(Value::is_null) {
            thread.insert("firstRunOrdinal".into(), run_ordinal.clone());
        }
        thread.insert("contextUsage".into(), turn.context_usage.clone());
        thread.insert("nativeMetadata".into(), turn.native_metadata.clone());
        thread.insert("updatedAt".into(), json!(now));
        state
            .provider_thread_by_session
            .insert(turn.native_thread_id.clone(), thread.clone());
        self.emit_provider_thread(&thread, false);
        let failed = settled == TurnEnd::Failed;
        let failure_item_ordinal = failed
            .then(|| turn.item_ordinal(&format!("terminal-failure:{}", turn.provider_turn_id)));
        let failure = failed.then(|| {
            let failure = terminal_failure(failure.as_ref().unwrap_or(&Value::Null));
            schema::failure(&failure)
                .as_object()
                .cloned()
                .unwrap_or_default()
        });
        self.emit(ProviderEvent::TurnTerminal(Box::new(TurnTerminal {
            driver: self.driver.into(),
            provider_thread_id: turn.provider_thread_id().to_owned(),
            provider_turn_id: turn.provider_turn_id.clone(),
            run_ordinal: run_ordinal.as_u64().unwrap_or(0),
            status: settled.as_str().to_owned(),
            failure,
            failure_item_ordinal: failure_item_ordinal.map(|ordinal| ordinal as u64),
            failure_item_id: None,
            retry: failed
                .then(|| {
                    turn.provider_retry
                        .as_ref()
                        .and_then(|retry| retry.retry.as_object().cloned())
                })
                .flatten(),
            retry_started_at: failed
                .then(|| {
                    turn.provider_retry
                        .as_ref()
                        .map(|retry| retry.started_at.clone())
                })
                .flatten(),
            reason: None,
            thread_disposition: options
                .thread_disposition
                .clone()
                .unwrap_or_else(|| "reusable".into()),
            prompt_dropped: None,
            child_turns_continue: options.child_turns_continue.then_some(true),
            retained_runtime_request_ids: None,
        })));
        self.report_runtime_gone(state);
        let _ = turn.completed.send(true);
        if settled == TurnEnd::Completed {
            self.detach_unawaited_tools(state, turn);
            self.offer_after_turn(state);
        }
    }

    fn active_thread_id(&self, state: &State) -> String {
        state
            .active_turn
            .as_ref()
            .map(|turn| turn.thread_id().to_owned())
            .unwrap_or_else(|| self.thread_id().to_owned())
    }
}
