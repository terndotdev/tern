//! The agent's `session/update`s: `projectAcpRuntimeSessionUpdateEffect` and
//! `handleSessionUpdate` for the generic flavor, the usage and session info a provider thread
//! carries (`publishProviderThreadState`), and the history a loaded session replays
//! (`recordLoadedHistory`, `appendLoadedHistory`).

use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value, json};
use tern_server_acp_core::model::content::joined_display_text;
use tern_server_acp_core::model::{
    AcpParsedSessionEvent, AcpToolCallState, AcpToolCallStatus, acp_content_block_display_text,
    embedded_terminal_ids_from_session_update, parse_session_update_event,
    session_update_is_replay,
};
use tern_server_acp_core::policy::{acp_changed_paths_of_tool_call, merge_acp_changed_paths};

use super::state::{State, TextKind};
use super::{NativeIds, Session, now};
use crate::tool_item::{
    append_tool_content_text, append_tool_output_text, set_tool_output_text, text_from_unknown,
};

/// `acpRootSessionUpdateIngestsOutput`: an update that shows the agent's reply going on.
pub(crate) fn root_update_ingests_output(notification: &Value) -> bool {
    let update = &notification["update"];
    let shows = |content: &Value| {
        acp_content_block_display_text(content).is_some_and(|text| !text.is_empty())
    };
    match update["sessionUpdate"].as_str().unwrap_or_default() {
        "agent_message_chunk" | "agent_thought_chunk" => shows(&update["content"]),
        "agent_message" | "agent_thought" => update["content"]
            .as_array()
            .is_some_and(|content| content.iter().any(shows)),
        "tool_call"
        | "tool_call_update"
        | "plan"
        | "plan_update"
        | "plan_removed"
        | "compaction_update"
        | "compaction_summary_chunk" => {
            parse_session_update_event(notification)
                .events
                .iter()
                .any(|event| {
                    matches!(
                        event,
                        AcpParsedSessionEvent::ToolCallUpdated { .. }
                            | AcpParsedSessionEvent::PlanUpdated { .. }
                    )
                })
        }
        _ => false,
    }
}

/// `acpIsMonitorChatter`.
pub(crate) fn is_monitor_chatter(text: &str) -> bool {
    MONITOR_CHATTER.is_match(text)
}

static MONITOR_CHATTER: LazyLock<Regex> = LazyLock::new(|| {
    #[expect(
        clippy::expect_used,
        reason = "the fixed pattern uses supported regex syntax and is exercised by monitor_chatter_requires_a_monitor_marker"
    )]
    let regex =
        Regex::new(r#"(?i)^\s*(?:<monitor-event\s|Monitor\s+["']?[0-9a-f-]{8,}["']?\s+ended)"#)
            .expect("the pattern compiles");
    regex
});

#[cfg(test)]
#[test]
fn monitor_chatter_requires_a_monitor_marker() {
    assert!(is_monitor_chatter("  <monitor-event status=\"ended\" />"));
    assert!(is_monitor_chatter("MONITOR 'deadbeef-1234' ended"));
    assert!(!is_monitor_chatter("The Monitor 'deadbeef-1234' ended"));
    assert!(!is_monitor_chatter("Monitor 'deadbeef-1234' started"));
}

impl Session {
    /// `projectAcpRuntimeSessionUpdateEffect`: an update the runtime applied, replays included.
    pub(crate) fn project_session_update(&self, state: &mut State, notification: &Value) {
        if session_update_is_replay(notification) {
            self.record_loaded_history(state, notification);
            return;
        }
        let session_id = notification["sessionId"].as_str().unwrap_or_default();
        if let Some(embedded) = embedded_terminal_ids_from_session_update(notification) {
            self.remember_embedded_terminals(
                state,
                session_id,
                &embedded.tool_call_id,
                embedded.terminal_ids,
            );
        }
        let update = &notification["update"];
        self.note_outliving_tool_end(state, update);
        match update["sessionUpdate"].as_str().unwrap_or_default() {
            "available_commands_update" => {
                let names = update["availableCommands"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|command| command["name"].as_str())
                    .map(|name| name.trim().to_lowercase())
                    .collect();
                let session_id = session_id.to_owned();
                state.advertised_commands.send_modify(|commands| {
                    commands.insert(session_id, names);
                });
            }
            "compaction_update" if update["status"] == "completed" => {
                let compaction_id = update["compactionId"].as_str().map(str::to_owned);
                self.mark_session_compacted(state, session_id, compaction_id.as_deref());
            }
            _ => {}
        }
        self.handle_session_update(state, notification);
    }

    /// `handleSessionUpdate`.
    pub(crate) fn handle_session_update(&self, state: &mut State, notification: &Value) {
        self.note_prompt_progress(state, Some(notification));
        if self.project_agent_terminal_update(state, notification) {
            return;
        }
        if state.active_turn.is_some() && self.project_detached_unawaited_tool(state, notification)
        {
            return;
        }
        let session_id = notification["sessionId"].as_str().unwrap_or_default();
        let update = &notification["update"];
        let kind = update["sessionUpdate"].as_str().unwrap_or_default();
        if self.flavor.reply_ends_with_usage_update()
            && let Some(turn) = state.active_turn.as_mut()
            && turn.native_thread_id == session_id
        {
            if kind == "usage_update" {
                self.reply_ended(state);
            } else if root_update_ingests_output(notification) {
                turn.reply_open = true;
            }
        }
        // A reply can end before its continuation run starts; the run replays its end too.
        if self.flavor.reply_ends_with_usage_update()
            && kind == "usage_update"
            && state.active_turn.is_none()
            && !state.wakes.buffer.is_empty()
        {
            state.wakes.buffer.push(notification.clone());
        }
        if kind == "usage_update" || kind == "session_info_update" {
            self.record_thread_state(state, notification);
            return;
        }
        let Some(turn) = state.active_turn.as_mut() else {
            self.handle_update_between_turns(state, notification);
            return;
        };
        if turn.finalized {
            return;
        }
        if state.active_session_id.as_deref() != Some(session_id) {
            // matches upstream on purpose (`handleSessionUpdate` returns before
            // `rearmDeferredFinalize` for a child's update), revisit after the 18k switch.
            self.project_child_session_update(state, notification);
            return;
        }
        // Output from the agent means the provider it retried on recovered.
        if !matches!(
            kind,
            "tool_call_update" | "plan" | "plan_update" | "plan_removed"
        ) && root_update_ingests_output(notification)
        {
            self.emit_provider_retry(state, "completed");
        }
        let Some(turn) = state.active_turn.as_mut() else {
            return;
        };
        if turn.outgoing_prompt.is_some()
            && (kind == "user_message" || kind == "user_message_chunk")
        {
            let message_id = update["messageId"].as_str().map(str::to_owned);
            if turn.consumed_prompt_message_id.is_none()
                && kind == "user_message"
                && turn.outgoing_prompt.as_ref() == Some(&update["content"])
            {
                turn.consumed_prompt_message_id = message_id.clone();
            }
            if turn.consumed_prompt_message_id.is_some()
                && turn.consumed_prompt_message_id == message_id
            {
                return;
            }
        }
        let native_turn_id = turn.native_turn_id.clone();
        match kind {
            "state_update" => {
                let tool_call_id = format!("{native_turn_id}:requires-action");
                let existing = turn.tools.get(&tool_call_id).cloned();
                if update["state"] == "requires_action" {
                    let mut data = Map::new();
                    data.insert("state".into(), json!("requires_action"));
                    let tool = AcpToolCallState {
                        tool_call_id,
                        kind: Some("other".into()),
                        title: Some("Action required".into()),
                        status: Some(AcpToolCallStatus::RequiresAction),
                        data,
                        ..AcpToolCallState::default()
                    };
                    self.emit_tool(state, tool, None);
                } else if let Some(mut existing) = existing
                    && existing.status == Some(AcpToolCallStatus::RequiresAction)
                {
                    existing.status = Some(AcpToolCallStatus::Completed);
                    existing
                        .data
                        .insert("state".into(), update["state"].clone());
                    self.emit_tool(state, existing, None);
                }
            }
            "agent_message_chunk" | "agent_thought_chunk" => {
                if let Some(text) = acp_content_block_display_text(&update["content"]) {
                    let kind = if kind == "agent_message_chunk" {
                        TextKind::Assistant
                    } else {
                        TextKind::Reasoning
                    };
                    self.append_text(state, kind, &text, update["messageId"].as_str());
                }
            }
            "user_message" | "agent_message" | "agent_thought" => {
                let Some(content) = update["content"].as_array() else {
                    return;
                };
                let text = joined_display_text(content);
                let kind = match kind {
                    "user_message" => TextKind::User,
                    "agent_message" => TextKind::Assistant,
                    _ => TextKind::Reasoning,
                };
                self.replace_text(state, kind, &text, update["messageId"].as_str());
            }
            "tool_call_content_chunk" => self.tool_call_content_chunk(state, update),
            "compaction_summary_chunk" => {
                if let Some(text) = acp_content_block_display_text(&update["content"]) {
                    let compaction_id = update["compactionId"].as_str().unwrap_or_default();
                    let tool_call_id = format!("acp-compaction:{compaction_id}");
                    let previous = turn.tools.get(&tool_call_id).cloned().unwrap_or_else(|| {
                        let mut data = Map::new();
                        data.insert("toolCallId".into(), json!(tool_call_id));
                        AcpToolCallState {
                            tool_call_id: tool_call_id.clone(),
                            kind: Some("think".into()),
                            title: Some("Compact context".into()),
                            status: Some(AcpToolCallStatus::InProgress),
                            data,
                            ..AcpToolCallState::default()
                        }
                    });
                    self.emit_tool(state, append_tool_output_text(previous, &text), None);
                }
            }
            "user_message_chunk" => {}
            _ => {
                for event in parse_session_update_event(notification).events {
                    match event {
                        AcpParsedSessionEvent::ToolCallUpdated { tool_call, .. } => {
                            self.emit_tool(state, tool_call, None);
                        }
                        AcpParsedSessionEvent::PlanUpdated { payload, .. } => {
                            self.emit_plan(state, &payload, kind != "plan");
                        }
                        AcpParsedSessionEvent::NoticeReceived {
                            severity,
                            title,
                            description,
                            ..
                        } => {
                            self.emit_notice(state, &severity, &title, description.as_deref());
                        }
                        AcpParsedSessionEvent::UnknownUpdate { update_type, .. } => {
                            let mut data = Map::new();
                            data.insert("updateType".into(), json!(update_type));
                            let tool = AcpToolCallState {
                                tool_call_id: format!("{native_turn_id}:unsupported:{update_type}"),
                                kind: Some("other".into()),
                                title: Some(format!("Unsupported ACP update: {update_type}")),
                                status: Some(AcpToolCallStatus::Completed),
                                data,
                                ..AcpToolCallState::default()
                            };
                            self.emit_tool(state, tool, None);
                        }
                        _ => {}
                    }
                }
            }
        }
        self.rearm_deferred_finalize(state);
    }

    /// `tool_call_content_chunk`: streamed tool output, and the paths a diff chunk names.
    fn tool_call_content_chunk(&self, state: &mut State, update: &Value) {
        let Some(turn) = state.active_turn.as_ref() else {
            return;
        };
        let content = &update["content"];
        let content_type = content["type"].as_str().unwrap_or_default();
        let text = match content_type {
            "content" => acp_content_block_display_text(&content["content"]),
            "diff" if content.get("changes").is_some() => {
                content["patch"]["text"].as_str().map(str::to_owned)
            }
            "diff" => content["newText"].as_str().map(str::to_owned),
            _ => None,
        };
        let chunk_paths = acp_changed_paths_of_tool_call(&json!({ "content": [content] }));
        let names_paths = chunk_paths.is_worth_keeping();
        if text.is_none() && !names_paths {
            return;
        }
        let tool_call_id = update["toolCallId"].as_str().unwrap_or_default();
        let mut previous = turn.tools.get(tool_call_id).cloned().unwrap_or_else(|| {
            let mut data = Map::new();
            data.insert("toolCallId".into(), json!(tool_call_id));
            AcpToolCallState {
                tool_call_id: tool_call_id.to_owned(),
                status: Some(AcpToolCallStatus::InProgress),
                data,
                ..AcpToolCallState::default()
            }
        });
        if names_paths {
            previous.changed_paths = Some(merge_acp_changed_paths(
                previous.changed_paths.as_ref(),
                Some(&chunk_paths),
            ));
        }
        let next = match text {
            None => previous,
            Some(text) => {
                let has_raw_output = previous.data.get("rawOutput").is_some();
                if content_type == "content" && !has_raw_output {
                    let content = append_tool_content_text(previous.data.get("content"), &text);
                    previous.data.insert("content".into(), content);
                    previous
                } else if !has_raw_output {
                    let prior = previous
                        .data
                        .get("content")
                        .and_then(text_from_unknown)
                        .unwrap_or_default();
                    set_tool_output_text(previous, &format!("{prior}{text}"))
                } else {
                    append_tool_output_text(previous, &text)
                }
            }
        };
        self.emit_tool(state, next, None);
    }

    /// The usage and session info of `usage_update` and `session_info_update`.
    fn record_thread_state(&self, state: &mut State, notification: &Value) {
        let session_id = notification["sessionId"].as_str().unwrap_or_default();
        let event = parse_session_update_event(notification)
            .events
            .into_iter()
            .find(|event| {
                matches!(
                    event,
                    AcpParsedSessionEvent::UsageUpdated { .. }
                        | AcpParsedSessionEvent::SessionInfoUpdated { .. }
                )
            });
        match event {
            Some(AcpParsedSessionEvent::UsageUpdated { usage, .. }) => {
                let usage = Value::Object(usage);
                state
                    .context_usage_by_session
                    .insert(session_id.to_owned(), usage.clone());
                if let Some(turn) = state.active_turn.as_mut()
                    && turn.native_thread_id == session_id
                {
                    turn.context_usage = usage;
                }
            }
            Some(AcpParsedSessionEvent::SessionInfoUpdated { metadata, .. }) => {
                let merged = state
                    .native_metadata_by_session
                    .entry(session_id.to_owned())
                    .or_default();
                merged.extend(metadata);
                let merged = Value::Object(merged.clone());
                if let Some(turn) = state.active_turn.as_mut()
                    && turn.native_thread_id == session_id
                {
                    turn.native_metadata = merged;
                }
            }
            _ => return,
        }
        self.publish_provider_thread_state(state, session_id);
    }

    /// `publishProviderThreadState`.
    pub(crate) fn publish_provider_thread_state(&self, state: &mut State, session_id: &str) {
        let Some(known) = state.provider_thread_by_session.get(session_id) else {
            return;
        };
        let idle = state.active_turn.is_none();
        let mut thread = known.clone();
        if idle && thread.get("status") == Some(&json!("active")) {
            thread.insert("status".into(), json!("idle"));
        }
        let usage = state
            .context_usage_by_session
            .get(session_id)
            .cloned()
            .or_else(|| known.get("contextUsage").filter(|v| !v.is_null()).cloned())
            .unwrap_or(Value::Null);
        let metadata = state
            .native_metadata_by_session
            .get(session_id)
            .map(|metadata| Value::Object(metadata.clone()))
            .or_else(|| {
                known
                    .get("nativeMetadata")
                    .filter(|v| !v.is_null())
                    .cloned()
            })
            .unwrap_or(Value::Null);
        thread.insert("contextUsage".into(), usage);
        thread.insert("nativeMetadata".into(), metadata);
        thread.insert("updatedAt".into(), json!(now()));
        state
            .provider_thread_by_session
            .insert(session_id.to_owned(), thread.clone());
        self.emit_provider_thread(&thread, idle);
    }

    /// `recordLoadedHistory`: the transcript a loaded session replays, kept for
    /// `readThreadSnapshot`.
    pub(crate) fn record_loaded_history(&self, state: &mut State, notification: &Value) {
        let session_id = notification["sessionId"].as_str().unwrap_or_default();
        let current = state
            .loading_session_id
            .as_deref()
            .or(state.active_session_id.as_deref());
        if current != Some(session_id) {
            return;
        }
        let update = &notification["update"];
        let kind = update["sessionUpdate"].as_str().unwrap_or_default();
        let role = match kind {
            "user_message_chunk" | "user_message" => "user",
            "agent_thought_chunk" | "agent_thought" => "thought",
            "agent_message_chunk" | "agent_message" => "assistant",
            "tool_call" | "tool_call_update" | "plan" | "plan_update" | "plan_removed" => {
                state.snapshot.loading_role = None;
                state.snapshot.loading_message_id = None;
                return;
            }
            _ => return,
        };
        if kind.ends_with("_chunk") {
            let Some(text) = acp_content_block_display_text(&update["content"]) else {
                return;
            };
            if !MONITOR_CHATTER.is_match(&text) {
                self.append_loaded_history(state, notification, role, &text, false);
            }
        } else {
            let Some(content) = update["content"].as_array() else {
                return;
            };
            let text = joined_display_text(content);
            self.append_loaded_history(state, notification, role, &text, true);
        }
    }

    /// `appendLoadedHistory`.
    fn append_loaded_history(
        &self,
        state: &mut State,
        notification: &Value,
        role: &'static str,
        text: &str,
        replace: bool,
    ) {
        if text.is_empty() && !replace {
            return;
        }
        let now = now();
        let session_id = notification["sessionId"].as_str().unwrap_or_default();
        let source = notification["update"]["messageId"]
            .as_str()
            .filter(|id| !id.is_empty())
            .map(str::to_owned);
        let snapshot = &mut state.snapshot;
        let starts_new = snapshot.loading_role != Some(role)
            || (source.is_some() && snapshot.loading_message_id != source);
        let loading_index = if starts_new {
            snapshot.loading_index + 1
        } else {
            snapshot.loading_index
        };
        let native_item_id = match &source {
            None => format!("{session_id}:history:{role}:{loading_index}"),
            Some(source) => format!("{session_id}:history:{role}:message:{source}"),
        };
        let message_id = NativeIds::of(self, state).message(&native_item_id);
        let snapshot = &mut state.snapshot;
        let previous = snapshot.messages.get(&message_id).cloned();
        if previous.is_none() {
            snapshot.order.push(message_id.clone());
        }
        let previous_field = |key: &str| previous.as_ref().and_then(|p| p.get(key)).cloned();
        let previous_text = previous_field("text")
            .and_then(|text| text.as_str().map(str::to_owned))
            .unwrap_or_default();
        let message = json!({
            "createdBy": previous_field("createdBy").unwrap_or_else(|| json!(if role == "user" { "user" } else { "agent" })),
            "creationSource": previous_field("creationSource").unwrap_or_else(|| json!("provider")),
            "id": message_id,
            "threadId": self.thread_id(),
            "runId": null,
            "nodeId": null,
            "role": if role == "user" { "user" } else { "assistant" },
            "text": if replace { text.to_owned() } else { format!("{previous_text}{text}") },
            "attachments": [],
            "streaming": false,
            "createdAt": previous_field("createdAt").unwrap_or_else(|| json!(now)),
            "updatedAt": now,
        });
        if let Value::Object(message) = message {
            snapshot.messages.insert(message_id.clone(), message);
        }
        if role == "thought" && !snapshot.reasoning_ids.contains(&message_id) {
            snapshot.reasoning_ids.push(message_id);
        }
        snapshot.loading_role = Some(role);
        snapshot.loading_message_id = source.or(if starts_new {
            None
        } else {
            snapshot.loading_message_id.clone()
        });
        snapshot.loading_index = loading_index;
    }
}
