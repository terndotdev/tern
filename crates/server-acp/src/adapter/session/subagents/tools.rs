//! What a subagent's own session reports: its replies (`projectSubagentNotification`) and its
//! tool calls (`projectSubagentTool`), shown in the child thread.

use serde_json::{Map, Value, json};
use tern_server_acp_core::flavor::ToolCallFiles;
use tern_server_acp_core::model::{
    AcpParsedSessionEvent, AcpToolCallState, AcpToolCallStatus, acp_content_block_display_text,
    extract_mcp_tool_call_identity, merge_tool_call_state, parse_session_update_event,
};
use tern_server_acp_core::policy::unknown_record;
use tern_server_provider::mcp_tool_presentation::mcp_tool_presentation;

use super::super::state::State;
use super::super::tools::should_persist_tool_update;
use super::super::{NativeIds, Session, now};
use super::SubagentKey;
use crate::adapter::schema;
use crate::adapter::tool_item::{
    ProjectedToolStatus, append_tool_content_text, is_completed_status, tool_status,
};

/// What a child's session reports of a tool: a call's state, or a chunk of its output.
pub(crate) enum ChildTool<'a> {
    Call(Box<AcpToolCallState>),
    Chunk(&'a Value),
}

impl Session {
    /// `projectSubagentNotification`: a child's reply or a chunk of its tool's output.
    pub(crate) fn project_subagent_notification(
        &self,
        state: &mut State,
        key: SubagentKey,
        notification: &Value,
    ) {
        let update = &notification["update"];
        let session_id = notification["sessionId"].as_str().unwrap_or_default();
        match update["sessionUpdate"].as_str().unwrap_or_default() {
            "agent_message_chunk" => {
                if let Some(text) = acp_content_block_display_text(&update["content"]) {
                    self.emit_subagent_assistant(
                        state,
                        key,
                        &text,
                        false,
                        update["messageId"].as_str(),
                    );
                }
            }
            "tool_call_content_chunk" => {
                self.project_subagent_tool(state, key, session_id, ChildTool::Chunk(update), None);
            }
            "agent_message" => {
                let Some(content) = update.get("content") else {
                    return;
                };
                let text = content
                    .as_array()
                    .map(|blocks| {
                        blocks
                            .iter()
                            .filter_map(acp_content_block_display_text)
                            .collect::<Vec<_>>()
                            .join("\n")
                    })
                    .unwrap_or_default();
                self.emit_subagent_assistant(state, key, &text, true, update["messageId"].as_str());
            }
            _ => {}
        }
    }

    /// `projectSubagentTool`: a child's tool call, as a tool item of the child thread.
    /// `projected` forces its status; otherwise one the open turn stopped shows interrupted.
    pub(crate) fn project_subagent_tool(
        &self,
        state: &mut State,
        key: SubagentKey,
        session_id: &str,
        tool: ChildTool<'_>,
        projected: Option<ProjectedToolStatus>,
    ) {
        let owner_interrupted = state.active_turn.as_ref().map(|turn| turn.interrupted);
        let root_session_id = state.active_session_id.clone();
        let ids = NativeIds::of(self, state);
        let embedded = {
            let tool_call_id = match &tool {
                ChildTool::Call(call) => call.tool_call_id.clone(),
                ChildTool::Chunk(chunk) => {
                    chunk["toolCallId"].as_str().unwrap_or_default().to_owned()
                }
            };
            let mut commands = self.session_terminal_commands(state, session_id, &tool_call_id);
            if let Some(root) = &root_session_id {
                commands.extend(self.session_terminal_commands(state, root, &tool_call_id));
            }
            commands
        };
        let Some(subagent) = state.subagents.get_mut(key) else {
            return;
        };
        let native_task_id = subagent.task.native_task_id.clone();
        let tool_call_id = match &tool {
            ChildTool::Call(call) => call.tool_call_id.clone(),
            ChildTool::Chunk(chunk) => chunk["toolCallId"].as_str().unwrap_or_default().to_owned(),
        };
        let item_key = if subagent.child_session_id.as_deref() == Some(session_id) {
            format!("{native_task_id}:tool:{tool_call_id}")
        } else {
            format!("{native_task_id}:session:{session_id}:tool:{tool_call_id}")
        };
        subagent
            .tool_session_ids
            .insert(item_key.clone(), session_id.to_owned());
        let previous = subagent.tools.get(&item_key).cloned();
        let incoming = match tool {
            ChildTool::Call(call) => *call,
            ChildTool::Chunk(chunk) => {
                if chunk["content"]["type"] != "content" {
                    return;
                }
                let Some(text) = acp_content_block_display_text(&chunk["content"]["content"])
                    .filter(|text| !text.is_empty())
                else {
                    return;
                };
                // The chunk extends `content` alone, which a call's `rawOutput` hides: this
                // matches upstream on purpose (`projectSubagentTool`), revisit after the 18k
                // switch.
                let mut data = Map::new();
                data.insert(
                    "content".into(),
                    append_tool_content_text(
                        previous
                            .as_ref()
                            .and_then(|previous| previous.data.get("content")),
                        &text,
                    ),
                );
                AcpToolCallState {
                    tool_call_id: tool_call_id.clone(),
                    data,
                    ..AcpToolCallState::default()
                }
            }
        };
        let merged = merge_tool_call_state(previous.as_ref(), &incoming);
        let mut projected = projected.or_else(|| {
            (owner_interrupted == Some(true) && merged.status == Some(AcpToolCallStatus::Failed))
                .then_some(ProjectedToolStatus::Interrupted)
        });
        if merged.status != Some(AcpToolCallStatus::Failed) {
            subagent.interrupted_tool_ids.remove(&item_key);
        }
        if projected == Some(ProjectedToolStatus::Interrupted) {
            subagent.interrupted_tool_ids.insert(item_key.clone());
        }
        if merged.status == Some(AcpToolCallStatus::Failed)
            && subagent.interrupted_tool_ids.contains(&item_key)
        {
            projected = Some(ProjectedToolStatus::Interrupted);
        }
        subagent.tools.set(&item_key, merged.clone());
        if projected.is_none()
            && !should_persist_tool_update(
                &mut subagent.tool_updates_skipped,
                &item_key,
                previous.as_ref(),
                &merged,
            )
        {
            return;
        }
        let identity = extract_mcp_tool_call_identity(&merged, &embedded);
        let now = now();
        let status = projected.unwrap_or_else(|| tool_status(merged.status));
        let started_at = subagent
            .tool_started_at
            .entry(item_key.clone())
            .or_insert_with(|| now.clone())
            .clone();
        let ordinal = subagent.child_ordinal(&item_key);
        let title = merged
            .title
            .clone()
            .or_else(|| merged.kind.clone())
            .unwrap_or_else(|| "Tool".to_owned());
        let mut item = schema::object(json!({
            "id": ids.turn_item(&item_key),
            "threadId": subagent.child_thread_id,
            "runId": null,
            "nodeId": subagent.child_root_node_id,
            "providerThreadId": subagent.task.provider_thread_id,
            "providerTurnId": null,
            "nativeItemRef": self.native_ref(&item_key, "strong"),
            "parentItemId": null,
            "ordinal": ordinal,
            "status": status.as_str(),
            "title": title,
            "startedAt": started_at,
            "completedAt": if is_completed_status(status) { json!(now) } else { Value::Null },
            "updatedAt": now,
            "type": "dynamic_tool",
        }));
        let tool_name = match &identity {
            Some(identity) => {
                let raw_output = merged.data.get("rawOutput");
                let source = unknown_record(raw_output)
                    .and_then(|record| unknown_record(record.get("result")).or(Some(record)))
                    .and_then(|record| unknown_record(record.get("_meta")))
                    .and_then(|meta| meta.get("source"))
                    .cloned();
                let mut presentation = json!({
                    "serverName": identity.server,
                    "toolName": identity.tool,
                });
                if let Some(source) = source {
                    presentation["source"] = source;
                }
                if let Value::Object(presentation) = mcp_tool_presentation(&presentation) {
                    item.extend(presentation);
                }
                format!("{}.{}", identity.server, identity.tool)
            }
            None => title,
        };
        item.insert("toolName".into(), json!(tool_name));
        item.insert(
            "input".into(),
            merged.data.get("rawInput").cloned().unwrap_or(Value::Null),
        );
        item.insert(
            "output".into(),
            merged
                .data
                .get("rawOutput")
                .filter(|output| !output.is_null())
                .or_else(|| merged.data.get("content"))
                .cloned()
                .unwrap_or(Value::Null),
        );
        self.emit_turn_item(&item);
    }

    /// An update of a session other than the root's, which is a subagent's own: its subagent
    /// reports, tool calls and replies. Replies of a session no subagent names yet wait for it.
    pub(crate) fn project_child_session_update(&self, state: &mut State, notification: &Value) {
        if !self.flavor.reports_subagents() {
            return;
        }
        let Some(turn) = state.active_turn.as_mut() else {
            return;
        };
        let session_id = notification["sessionId"].as_str().unwrap_or_default();
        let update = &notification["update"];
        let key = turn.subagents.by_session.get(session_id).copied();
        match update["sessionUpdate"].as_str().unwrap_or_default() {
            "tool_call" | "tool_call_update" => {
                let Some(key) = key else {
                    return;
                };
                for event in parse_session_update_event(notification).events {
                    let AcpParsedSessionEvent::ToolCallUpdated { tool_call, .. } = event else {
                        continue;
                    };
                    let tool_call = self.flavor.normalize_tool_call(
                        tool_call,
                        ToolCallFiles::Read(&state.tool_call_files),
                    );
                    if let Some(report) = self.subagent_update(&tool_call) {
                        let names_child = state.subagents.get(key).is_some_and(|subagent| {
                            report.native_task_id == subagent.task.native_task_id
                        }) || report.child_session_id.as_deref()
                            == Some(session_id);
                        if names_child {
                            self.emit_subagent(state, report);
                        }
                        continue;
                    }
                    self.project_subagent_tool(
                        state,
                        key,
                        session_id,
                        ChildTool::Call(Box::new(tool_call)),
                        None,
                    );
                }
            }
            "tool_call_content_chunk" => {
                if let Some(key) = key {
                    self.project_subagent_tool(
                        state,
                        key,
                        session_id,
                        ChildTool::Chunk(update),
                        None,
                    );
                }
            }
            kind => {
                let displayable = match kind {
                    "agent_message_chunk" => {
                        acp_content_block_display_text(&update["content"]).is_some()
                    }
                    "agent_message" => update.get("content").is_some(),
                    _ => false,
                };
                if !displayable {
                    return;
                }
                match key {
                    Some(key) => self.project_subagent_notification(state, key, notification),
                    None => turn
                        .subagents
                        .pending_notifications
                        .entry(session_id.to_owned())
                        .or_default()
                        .push(notification.clone()),
                }
            }
        }
    }
}
