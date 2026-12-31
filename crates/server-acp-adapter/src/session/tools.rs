//! What a turn shows of the agent's work: tool calls (`emitTool`), notices (`emitNotice`) and
//! the terminals the agent runs itself (`projectAgentTerminalUpdate`). Plans are in
//! [`super::plans`].
//!
//! The generic flavor has no background tasks or subagents, and tern's MCP tool results are not
//! recovered from the MCP server yet (`mcpSessions.takeToolResult`, a later slice): a call to
//! tern's tools shows the output the agent reported.

use serde_json::{Map, Value, json};
use tern_server_acp_core::flavor::{SubagentStatus, ToolCallFiles};
use tern_server_acp_core::model::{
    AcpToolCallState, AcpToolCallStatus, MAX_AGENT_TERMINAL_OUTPUT_CHARS,
    apply_acp_agent_terminal_update, extract_mcp_tool_call_identity, merge_tool_call_state,
    tool_call_visible_output_changed,
};
use tern_server_acp_core::policy::unknown_record;
use tern_server_provider::mcp_tool_presentation::mcp_tool_presentation;

use super::state::State;
use super::{NativeIds, Session, now};
use crate::schema::object;
use crate::tool_item::{
    ProjectedToolStatus, acp_mcp_tool_call_output, is_completed_status, node_status,
    set_tool_output_text, standard_tool_item, tool_status,
};

/// `TOOL_UPDATE_PERSIST_EVERY`.
const TOOL_UPDATE_PERSIST_EVERY: usize = 10;

/// The tool call that shows a terminal of the agent's no tool call embeds.
pub(crate) fn agent_terminal_tool_id(terminal_id: &str) -> String {
    format!("acp-agent-terminal:{terminal_id}")
}

/// `sessionScopedId`.
pub(crate) fn session_scoped_id(session_id: &str, native_id: &str) -> String {
    json!([session_id, native_id]).to_string()
}

/// `shouldPersistToolUpdate`: a tool's update is shown when it ends or changes what is shown,
/// and otherwise every tenth time.
pub(crate) fn should_persist_tool_update(
    skipped: &mut std::collections::HashMap<String, usize>,
    key: &str,
    previous: Option<&AcpToolCallState>,
    next: &AcpToolCallState,
) -> bool {
    let count = skipped.get(key).copied().unwrap_or(0);
    let persist = matches!(
        next.status,
        Some(AcpToolCallStatus::Completed | AcpToolCallStatus::Failed)
    ) || previous.is_none_or(|previous| {
        previous.status != next.status
            || previous.title != next.title
            || tool_call_visible_output_changed(previous, next)
    }) || count + 1 >= TOOL_UPDATE_PERSIST_EVERY;
    skipped.insert(key.to_owned(), if persist { 0 } else { count + 1 });
    persist
}

impl Session {
    /// `emitTool`: the tool shows, and a settled turn it no longer holds may complete.
    pub(crate) fn emit_tool(
        &self,
        state: &mut State,
        incoming: AcpToolCallState,
        projected: Option<ProjectedToolStatus>,
    ) {
        self.show_tool(state, incoming, projected);
        self.rearm_deferred_finalize(state);
    }

    fn show_tool(
        &self,
        state: &mut State,
        incoming: AcpToolCallState,
        projected: Option<ProjectedToolStatus>,
    ) {
        let ids = NativeIds::of(self, state);
        let embedded_commands = self.embedded_terminal_commands(state, &incoming.tool_call_id);
        let Some(turn) = state.active_turn.as_mut() else {
            return;
        };
        let previous = turn.tools.get(&incoming.tool_call_id).cloned();
        let tool_call = self.flavor.normalize_tool_call(
            merge_tool_call_state(previous.as_ref(), &incoming),
            ToolCallFiles::Read(&state.tool_call_files),
        );
        turn.tools.set(tool_call.clone());
        let stopped = projected.or_else(|| {
            (tool_call.status == Some(AcpToolCallStatus::Failed)
                && turn.stopped_tool_call_ids.contains(&tool_call.tool_call_id))
            .then_some(ProjectedToolStatus::Interrupted)
        });
        if let Some(mut update) = self.subagent_update(&tool_call) {
            let spawns = turn.subagents.find(&update).is_none()
                && !(update.prompt.is_empty() && update.title.is_none())
                && update.suppress_normal_tool != Some(false);
            if spawns {
                self.close_text_streams_for_new_tool(state);
            }
            if stopped == Some(ProjectedToolStatus::Interrupted)
                && update.status == SubagentStatus::Failed
            {
                update.status = SubagentStatus::Interrupted;
            }
            let shows_tool = update.suppress_normal_tool == Some(false);
            self.emit_subagent(state, update);
            if !shows_tool {
                return;
            }
        }
        let Some(turn) = state.active_turn.as_mut() else {
            return;
        };
        if stopped.is_none()
            && !should_persist_tool_update(
                &mut turn.tool_updates_skipped,
                &tool_call.tool_call_id,
                previous.as_ref(),
                &tool_call,
            )
        {
            return;
        }
        let status = stopped.unwrap_or_else(|| {
            if turn.interrupted && tool_call.status == Some(AcpToolCallStatus::Failed) {
                ProjectedToolStatus::Interrupted
            } else {
                tool_status(tool_call.status)
            }
        });
        let now = now();
        let native_item_id = format!("{}:tool:{}", turn.native_thread_id, tool_call.tool_call_id);
        if !turn.item_ordinals.contains_key(&native_item_id) {
            self.close_text_streams_for_new_tool(state);
        }
        let Some(turn) = state.active_turn.as_mut() else {
            return;
        };
        let ordinal = turn.item_ordinal(&native_item_id);
        let node_id = ids.node(&native_item_id);
        let reference = self.native_ref(&tool_call.tool_call_id, "strong");
        let started_at = turn
            .tool_started_at
            .entry(tool_call.tool_call_id.clone())
            .or_insert_with(|| now.clone())
            .clone();
        let completed_at = if is_completed_status(status) {
            json!(now)
        } else {
            Value::Null
        };
        let title = tool_call.title.clone();
        self.emit_node(&object(json!({
            "id": node_id,
            "threadId": turn.thread_id(),
            "runId": turn.run_id(),
            "parentNodeId": turn.root_node_id(),
            "rootNodeId": turn.root_node_id(),
            "kind": "tool_call",
            "status": node_status(status),
            "countsForRun": true,
            "providerThreadId": turn.provider_thread_id(),
            "providerTurnId": turn.provider_turn_id,
            "nativeItemRef": reference,
            "runtimeRequestId": null,
            "checkpointScopeId": null,
            "startedAt": started_at,
            "completedAt": completed_at,
        })));
        let base = object(json!({
            "id": ids.turn_item(&native_item_id),
            "threadId": turn.thread_id(),
            "runId": turn.run_id(),
            "nodeId": node_id,
            "providerThreadId": turn.provider_thread_id(),
            "providerTurnId": turn.provider_turn_id,
            "nativeItemRef": reference,
            "parentItemId": null,
            "ordinal": ordinal,
            "status": status.as_str(),
            "title": title,
            "startedAt": started_at,
            "completedAt": completed_at,
            "updatedAt": now,
        }));
        let raw_output = tool_call
            .data
            .get("rawOutput")
            .filter(|value| !value.is_null())
            .or_else(|| tool_call.data.get("content"))
            .cloned();
        let item = if tool_call.tool_call_id.starts_with("acp-compaction:") {
            let mut item = base;
            item.insert("type".into(), json!("compaction"));
            item.insert("driver".into(), json!(self.driver));
            let summary = (status == ProjectedToolStatus::Failed)
                .then(|| {
                    tool_call
                        .data
                        .get("compactionError")
                        .and_then(crate::tool_item::text_from_unknown)
                })
                .flatten()
                .filter(|summary| !summary.is_empty())
                .or_else(|| {
                    raw_output
                        .as_ref()
                        .and_then(crate::tool_item::text_from_unknown)
                });
            if let Some(summary) = summary {
                item.insert("summary".into(), json!(summary));
            }
            if let Some(used) = turn.context_usage.get("usedTokens") {
                item.insert("beforeTokenCount".into(), used.clone());
            }
            item
        } else if let Some(identity) =
            extract_mcp_tool_call_identity(&tool_call, &embedded_commands)
        {
            let raw_input = unknown_record(tool_call.data.get("rawInput"));
            let input = identity
                .input
                .clone()
                .or_else(|| {
                    raw_input
                        .and_then(|record| unknown_record(record.get("arguments")))
                        .cloned()
                })
                .or_else(|| raw_input.cloned())
                .unwrap_or_default();
            let output = raw_output.as_ref().map(acp_mcp_tool_call_output);
            let raw_output_record = raw_output
                .as_ref()
                .and_then(|value| unknown_record(Some(value)));
            let source = raw_output_record
                .and_then(|record| unknown_record(record.get("result")).or(Some(record)))
                .and_then(|record| unknown_record(record.get("_meta")))
                .and_then(|meta| meta.get("source"))
                .cloned();
            let mut presentation_input = json!({
                "serverName": identity.server,
                "toolName": identity.tool,
            });
            if let Some(source) = source {
                presentation_input["source"] = source;
            }
            let mut item = base;
            item.insert("title".into(), Value::Null);
            if let Value::Object(presentation) = mcp_tool_presentation(&presentation_input) {
                item.extend(presentation);
            }
            item.insert("type".into(), json!("dynamic_tool"));
            item.insert(
                "toolName".into(),
                json!(format!("{}.{}", identity.server, identity.tool)),
            );
            item.insert("input".into(), Value::Object(input));
            if let Some(output) = output {
                item.insert("output".into(), output);
            }
            item
        } else {
            standard_tool_item(base, &tool_call, status, title.as_deref())
        };
        if tool_call.tool_call_id.starts_with("acp-compaction:")
            && status == ProjectedToolStatus::Completed
        {
            let session_id = turn.native_thread_id.clone();
            turn.context_usage = Value::Null;
            state.context_usage_by_session.remove(&session_id);
            let compaction_id = projected
                .is_none()
                .then(|| tool_call.tool_call_id["acp-compaction:".len()..].to_owned());
            self.mark_session_compacted(state, &session_id, compaction_id.as_deref());
        }
        self.emit_turn_item(&item);
    }

    /// `markSessionCompacted`: the next prompt resends tern's instructions.
    pub(crate) fn mark_session_compacted(
        &self,
        state: &mut State,
        session_id: &str,
        compaction_id: Option<&str>,
    ) {
        if let Some(compaction_id) = compaction_id {
            let key = format!("{session_id}\u{0}{compaction_id}");
            if !state.completed_compaction_ids.insert(key) {
                return;
            }
        }
        state.next_marker += 1;
        let marker = state.next_marker;
        state
            .compaction_markers
            .insert(session_id.to_owned(), marker);
        state.delivered_app_context.remove(session_id);
        if let Some(turn) = state.active_turn.as_mut()
            && turn.native_thread_id == session_id
        {
            turn.app_context_committed_sequence.clear();
            turn.app_context_offered = None;
        }
    }

    /// `embeddedTerminalCommands`.
    fn embedded_terminal_commands(&self, state: &State, tool_call_id: &str) -> Vec<String> {
        let Some(session_id) = state
            .active_turn
            .as_ref()
            .map(|turn| turn.native_thread_id.clone())
        else {
            return Vec::new();
        };
        self.session_terminal_commands(state, &session_id, tool_call_id)
    }

    /// `embeddedTerminalCommands` of `session_id`: the commands of the terminals a tool call
    /// shows.
    pub(crate) fn session_terminal_commands(
        &self,
        state: &State,
        session_id: &str,
        tool_call_id: &str,
    ) -> Vec<String> {
        state
            .embedded_terminals
            .get(&session_scoped_id(session_id, tool_call_id))
            .into_iter()
            .flatten()
            .filter_map(|terminal_id| {
                state
                    .agent_terminals
                    .get(&session_scoped_id(session_id, terminal_id))
                    .and_then(|terminal| terminal.command.clone())
            })
            .collect()
    }

    /// `rememberEmbeddedTerminals`.
    pub(crate) fn remember_embedded_terminals(
        &self,
        state: &mut State,
        session_id: &str,
        tool_call_id: &str,
        terminal_ids: Vec<String>,
    ) {
        let key = session_scoped_id(session_id, tool_call_id);
        if let Some(previous) = state.embedded_terminals.remove(&key) {
            for terminal_id in previous {
                let terminal_key = session_scoped_id(session_id, &terminal_id);
                if let Some(ids) = state.tool_call_ids_by_agent_terminal.get_mut(&terminal_key) {
                    ids.retain(|id| id != tool_call_id);
                    if ids.is_empty() {
                        state.tool_call_ids_by_agent_terminal.remove(&terminal_key);
                    }
                }
            }
        }
        for terminal_id in &terminal_ids {
            let ids = state
                .tool_call_ids_by_agent_terminal
                .entry(session_scoped_id(session_id, terminal_id))
                .or_default();
            if !ids.iter().any(|id| id == tool_call_id) {
                ids.push(tool_call_id.to_owned());
            }
        }
        state.embedded_terminals.insert(key, terminal_ids);
    }

    /// `projectAgentTerminalUpdate`: whether the update was a terminal's.
    pub(crate) fn project_agent_terminal_update(
        &self,
        state: &mut State,
        notification: &Value,
    ) -> bool {
        let update = &notification["update"];
        let kind = update["sessionUpdate"].as_str().unwrap_or_default();
        if kind != "terminal_update" && kind != "terminal_output_chunk" {
            return false;
        }
        let session_id = notification["sessionId"].as_str().unwrap_or_default();
        let terminal_id = update["terminalId"].as_str().unwrap_or_default();
        let terminal_key = session_scoped_id(session_id, terminal_id);
        let next =
            apply_acp_agent_terminal_update(state.agent_terminals.get(&terminal_key), update);
        state
            .agent_terminals
            .insert(terminal_key.clone(), next.clone());
        let Some(turn) = state.active_turn.as_ref() else {
            return true;
        };
        if turn.native_thread_id != session_id {
            return true;
        }
        let status = match &next.exit_status {
            None => AcpToolCallStatus::InProgress,
            Some(exit) if exit["exitCode"] == 0 => AcpToolCallStatus::Completed,
            Some(_) => AcpToolCallStatus::Failed,
        };
        let linked = state
            .tool_call_ids_by_agent_terminal
            .get(&terminal_key)
            .filter(|ids| !ids.is_empty())
            .cloned();
        let projected = linked
            .clone()
            .unwrap_or_else(|| vec![agent_terminal_tool_id(terminal_id)]);
        let output = js_tail(&next.output, MAX_AGENT_TERMINAL_OUTPUT_CHARS);
        let projected: Vec<(String, Option<AcpToolCallState>)> = projected
            .into_iter()
            .map(|id| {
                let existing = turn.tools.get(&id).cloned();
                (id, existing)
            })
            .collect();
        for (tool_call_id, existing) in projected {
            let mut seeded = existing.clone().unwrap_or_else(|| {
                let mut data = Map::new();
                data.insert("toolCallId".into(), json!(tool_call_id));
                AcpToolCallState {
                    tool_call_id: tool_call_id.clone(),
                    kind: Some("execute".into()),
                    title: Some(next.command.clone().unwrap_or_else(|| "Terminal".into())),
                    status: Some(status),
                    command: next.command.clone(),
                    data,
                    ..AcpToolCallState::default()
                }
            });
            seeded.status = if linked.is_some() {
                existing.and_then(|tool| tool.status).or(Some(status))
            } else {
                Some(status)
            };
            if next.command.is_some() {
                seeded.command = next.command.clone();
            }
            self.emit_tool(state, set_tool_output_text(seeded, &output), None);
        }
        true
    }

    /// `emitNotice`: each notice is its own item, numbered by the turn's item count.
    pub(crate) fn emit_notice(
        &self,
        state: &mut State,
        severity: &str,
        title: &str,
        description: Option<&str>,
    ) {
        let ids = NativeIds::of(self, state);
        let Some(turn) = state.active_turn.as_mut() else {
            return;
        };
        let native_item_id = format!(
            "{}:notice:{}",
            turn.native_turn_id,
            turn.item_ordinals.len()
        );
        let now = now();
        let ordinal = turn.item_ordinal(&native_item_id);
        let level = if severity == "warning" || severity == "error" {
            severity
        } else {
            "info"
        };
        let message = match description {
            None => title.to_owned(),
            Some(description) => format!("{title}\n\n{description}"),
        };
        self.emit_turn_item(&object(json!({
            "id": ids.turn_item(&native_item_id),
            "threadId": turn.thread_id(),
            "runId": turn.run_id(),
            "nodeId": turn.root_node_id(),
            "providerThreadId": turn.provider_thread_id(),
            "providerTurnId": turn.provider_turn_id,
            "nativeItemRef": self.native_ref(&native_item_id, "weak"),
            "parentItemId": null,
            "ordinal": ordinal,
            "type": "system_notice",
            "status": "completed",
            "level": level,
            "title": title,
            "message": message,
            "startedAt": now,
            "completedAt": now,
            "updatedAt": now,
        })));
    }
}

/// `text.slice(-max)` in UTF-16 units.
fn js_tail(text: &str, max: usize) -> String {
    let units: Vec<u16> = text.encode_utf16().collect();
    if units.len() <= max {
        return text.to_owned();
    }
    String::from_utf16_lossy(&units[units.len() - max..])
}
