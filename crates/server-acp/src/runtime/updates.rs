//! `session/update` as the runtime takes it (`handleSessionUpdate` and the callback around it in
//! `AcpSessionRuntime.ts`): which updates reach the adapter, the assistant's text split into
//! segments, and tool calls merged and thinned.

use std::collections::{HashMap, VecDeque};

use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};

use super::{Inner, StartResult, State};
use crate::model::js::js_trim;
use crate::model::{
    self, AcpParsedSessionEvent as ParsedEvent, AcpToolCallEmitDecisionInput,
    AcpToolCallState as ToolCallState,
};
use crate::rpc::AcpError;

/// How many tool calls the runtime remembers having shown (`MAX_SHOWN_TOOL_CALL_IDS`).
const MAX_SHOWN_TOOL_CALL_IDS: usize = 256;
/// How many startup metadata updates wait for the session (`maxStartupMetadataUpdates`).
const MAX_STARTUP_METADATA_UPDATES: usize = 32;

/// What the runtime hands the adapter (`AcpSessionRuntimeEvent`).
#[derive(Debug)]
pub enum RuntimeEvent {
    Parsed(ParsedEvent),
    /// Everything before it was taken (`EventStreamBarrier`).
    Barrier(oneshot::Sender<()>),
    ConnectionTerminated(AcpError),
    /// A `session/load` answer that came after replay idle replaced the provisional setup.
    SessionSetupAdopted(StartResult),
}

/// A tool call the runtime follows until it completes (`AcpToolCallTrackedState`).
#[derive(Debug, Clone)]
pub(crate) struct TrackedToolCall {
    state: ToolCallState,
    last_emitted_detail_length: Option<usize>,
    skipped_since_emit: usize,
}

/// The open calls of the root and a bounded history of shown calls keyed by session.
#[derive(Debug, Default)]
pub(crate) struct ToolCalls {
    open: HashMap<String, TrackedToolCall>,
    shown: VecDeque<(String, String)>,
}

impl ToolCalls {
    pub(crate) fn clear(&mut self) {
        self.open.clear();
    }
}

/// The assistant message being written (`AcpAssistantSegmentState`).
#[derive(Debug, Default, Clone)]
pub(crate) struct AssistantSegment {
    next_segment_index: u64,
    active_item_id: Option<String>,
    active_message_id: Option<String>,
}

/// The callback on `session/update`: replays and startup metadata are held back, a loading
/// session's updates only mark replay activity, and only the root session's updates are
/// applied.
pub(crate) async fn receive(inner: &Inner, params: Value) {
    if !decodes(&params) {
        inner.handler.undecodable("session/update", &params);
        return;
    }
    let mut notification = normalize_v1(params);
    if let Some(transform) = &inner.options.hooks.transform_session_update {
        notification = transform(notification);
    }
    apply(inner, &notification).await;
    // The adapter's own handler runs after the runtime's, on every update, as upstream
    // registers both on the client.
    inner.handler.session_update(notification).await;
}

async fn apply(inner: &Inner, notification: &Value) {
    let _permit = inner.notifications.lock().await;
    let mut state = inner.lock();
    if state.termination.is_some() {
        return;
    }
    let session_id = notification["sessionId"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    let kind = update_kind(notification).to_owned();
    let mut load_gate = inner.load_gate();
    let loading_this_session = load_gate
        .as_ref()
        .is_some_and(|gate| gate.active && gate.session_id == session_id);
    if loading_this_session
        && model::session_update_counts_as_load_replay_activity(notification, Some(&session_id))
        && let Some(gate) = load_gate.as_mut()
    {
        gate.last_activity_at = Some(tokio::time::Instant::now());
    }
    if model::session_update_is_replay(notification) {
        return;
    }
    if state.starting {
        if is_startup_metadata_update(&kind) {
            buffer_metadata(
                &mut state.startup_metadata,
                &session_id,
                &kind,
                notification,
            );
        }
        return;
    }
    if loading_this_session {
        if kind == "config_option_update"
            && let Some(gate) = load_gate.as_mut()
        {
            gate.candidate_config_options =
                notification["update"]["configOptions"].as_array().cloned();
        }
        return;
    }
    drop(load_gate);
    // One runtime projects one root session; a child session's updates never mix into it.
    let is_root = state
        .started
        .as_ref()
        .is_some_and(|started| started.session_id == session_id);
    if is_startup_metadata_update(&kind)
        && let Some(adoption) = state.adoption.as_mut()
        && adoption
            .target
            .as_deref()
            .map_or(!is_root, |target| target == session_id)
    {
        buffer_metadata(&mut adoption.metadata, &session_id, &kind, notification);
        return;
    }
    if !is_root {
        return;
    }
    if !state.assistant_updates_open
        && matches!(
            kind.as_str(),
            "agent_message_chunk" | "agent_thought_chunk" | "agent_message" | "agent_thought"
        )
    {
        return;
    }
    process(inner, &mut state, notification);
}

/// `processSessionUpdate`: counts the session's own changes, then applies the update.
pub(crate) fn process(inner: &Inner, state: &mut State, notification: &Value) {
    match update_kind(notification) {
        "config_option_update" => {
            state.config_option_updates += 1;
            state.session_change_count += 1;
        }
        "current_mode_update" => state.session_change_count += 1,
        _ => {}
    }
    handle(inner, state, notification);
}

/// `handleSessionUpdate`.
fn handle(inner: &Inner, state: &mut State, params: &Value) {
    let events = &inner.events;
    if update_kind(params) == "config_option_update" {
        let config_options = params["update"]["configOptions"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        if let Some(modes) =
            model::parse_session_mode_state(&json!({ "configOptions": config_options }))
        {
            state.mode_state = Some(modes);
        }
        inner.config_options.send_replace(config_options);
    }
    let parsed = model::parse_session_update_event(params);
    if let Some(mode_id) = parsed.mode_id.as_deref() {
        if let Some(current) = state.mode_state.as_mut() {
            update_mode_state(current, mode_id);
        }
        // A mode-only update would otherwise leave the mode option showing the old mode.
        let config_options = inner.config_options.borrow().clone();
        let is_mode_select =
            |option: &Value| option["category"] == "mode" && option["type"] == "select";
        if config_options
            .iter()
            .any(|option| is_mode_select(option) && option["currentValue"] != mode_id)
        {
            let updated = config_options
                .into_iter()
                .map(|mut option| {
                    if is_mode_select(&option) {
                        option["currentValue"] = json!(mode_id);
                    }
                    option
                })
                .collect();
            inner.config_options.send_replace(updated);
        }
    }
    let session_id = params["sessionId"].as_str().unwrap_or_default();
    for event in parsed.events {
        match event {
            ParsedEvent::ToolCallUpdated {
                tool_call,
                raw_payload,
            } => {
                let tracked = state.tool_calls.open.get(&tool_call.tool_call_id).cloned();
                let previous = tracked.as_ref().map(|tracked| &tracked.state);
                let merged = model::merge_tool_call_state(previous, &tool_call);
                let decision =
                    model::decide_tool_call_update_emission(AcpToolCallEmitDecisionInput {
                        previous,
                        next: &merged,
                        last_emitted_detail_length: tracked
                            .as_ref()
                            .and_then(|tracked| tracked.last_emitted_detail_length),
                        skipped_since_emit: tracked
                            .as_ref()
                            .map_or(0, |tracked| tracked.skipped_since_emit),
                    });
                let active = tracked.is_some();
                if merged.status.is_some_and(|status| status.is_terminal()) {
                    state.tool_calls.open.remove(&merged.tool_call_id);
                } else {
                    state.tool_calls.open.insert(
                        merged.tool_call_id.clone(),
                        TrackedToolCall {
                            state: merged.clone(),
                            last_emitted_detail_length: if decision.emit {
                                Some(model::tool_call_progress_length(&merged))
                            } else {
                                tracked.and_then(|tracked| tracked.last_emitted_detail_length)
                            },
                            skipped_since_emit: decision.skipped_since_emit,
                        },
                    );
                }
                if !decision.emit {
                    continue;
                }
                let shown = (session_id.to_owned(), merged.tool_call_id.clone());
                if !state.tool_calls.shown.contains(&shown) {
                    state.tool_calls.shown.push_back(shown);
                    if state.tool_calls.shown.len() > MAX_SHOWN_TOOL_CALL_IDS {
                        state.tool_calls.shown.pop_front();
                    }
                    if !active {
                        close_assistant_segment(state, events);
                    }
                }
                let _ = events.send(RuntimeEvent::Parsed(ParsedEvent::ToolCallUpdated {
                    tool_call: merged,
                    raw_payload,
                }));
            }
            ParsedEvent::ContentDelta {
                message_id,
                text,
                raw_payload,
                ..
            } => {
                if js_trim(&text).is_empty() && state.assistant_segment.active_item_id.is_none() {
                    continue;
                }
                let item_id = ensure_assistant_segment(
                    state,
                    events,
                    session_id,
                    &inner.assistant_item_runtime_id,
                    message_id.as_deref(),
                );
                let _ = events.send(RuntimeEvent::Parsed(ParsedEvent::ContentDelta {
                    item_id: Some(item_id),
                    message_id,
                    text,
                    raw_payload,
                }));
            }
            ParsedEvent::ContentCompleted {
                message_id,
                text,
                raw_payload,
                ..
            } => {
                let item_id = ensure_assistant_segment(
                    state,
                    events,
                    session_id,
                    &inner.assistant_item_runtime_id,
                    message_id.as_deref(),
                );
                let _ = events.send(RuntimeEvent::Parsed(ParsedEvent::ContentCompleted {
                    item_id: Some(item_id),
                    message_id,
                    text,
                    raw_payload,
                }));
                close_assistant_segment(state, events);
            }
            event => {
                let _ = events.send(RuntimeEvent::Parsed(event));
            }
        }
    }
}

/// `updateModeState`: only a mode the session lists becomes current.
fn update_mode_state(modes: &mut model::AcpSessionModeState, next: &str) {
    let normalized = js_trim(next);
    if normalized.is_empty() {
        return;
    }
    if modes
        .available_modes
        .iter()
        .any(|mode| mode.id == normalized)
    {
        modes.current_mode_id = normalized.to_owned();
    }
}

fn ensure_assistant_segment(
    state: &mut State,
    events: &mpsc::UnboundedSender<RuntimeEvent>,
    session_id: &str,
    runtime_id: &str,
    message_id: Option<&str>,
) -> String {
    if let Some(message_id) = message_id {
        if state
            .assistant_segment
            .active_message_id
            .as_deref()
            .is_some_and(|active| active != message_id)
        {
            close_assistant_segment(state, events);
        }
        state.assistant_segment.active_message_id = Some(message_id.to_owned());
    }
    if let Some(item_id) = &state.assistant_segment.active_item_id {
        return item_id.clone();
    }
    let item_id = format!(
        "assistant:{session_id}:runtime:{runtime_id}:segment:{}",
        state.assistant_segment.next_segment_index
    );
    state.assistant_segment.next_segment_index += 1;
    state.assistant_segment.active_item_id = Some(item_id.clone());
    let _ = events.send(RuntimeEvent::Parsed(ParsedEvent::AssistantItemStarted {
        item_id: item_id.clone(),
    }));
    item_id
}

/// `closeActiveAssistantSegment`.
pub(crate) fn close_assistant_segment(
    state: &mut State,
    events: &mpsc::UnboundedSender<RuntimeEvent>,
) {
    state.assistant_segment.active_message_id = None;
    if let Some(item_id) = state.assistant_segment.active_item_id.take() {
        let _ = events.send(RuntimeEvent::Parsed(ParsedEvent::AssistantItemCompleted {
            item_id,
        }));
    }
}

fn is_startup_metadata_update(kind: &str) -> bool {
    matches!(
        kind,
        "current_mode_update" | "config_option_update" | "available_commands_update"
    )
}

fn buffer_metadata(metadata: &mut Vec<Value>, session_id: &str, kind: &str, notification: &Value) {
    metadata.retain(|previous| {
        previous["sessionId"].as_str() != Some(session_id) || update_kind(previous) != kind
    });
    metadata.push(notification.clone());
    let excess = metadata.len().saturating_sub(MAX_STARTUP_METADATA_UPDATES);
    metadata.drain(..excess);
}

pub(crate) fn update_kind(notification: &Value) -> &str {
    notification["update"]["sessionUpdate"]
        .as_str()
        .unwrap_or_default()
}

/// What `decodeSessionUpdate` refuses: a notification without its session or its update's kind
/// cannot be routed. The handler hears of it, as of any update that did not decode.
fn decodes(params: &Value) -> bool {
    params["sessionId"].is_string()
        && params["update"].is_object()
        && params["update"]["sessionUpdate"].is_string()
}

/// `normalizeV1SessionUpdate`: a v1 `null` tool name means unchanged, and command inputs take
/// v2's form.
fn normalize_v1(mut notification: Value) -> Value {
    let kind = update_kind(&notification).to_owned();
    let update = &mut notification["update"];
    match kind.as_str() {
        "tool_call" | "tool_call_update" => {
            if let Some(fields) = update.as_object_mut()
                && fields.get("name") == Some(&Value::Null)
            {
                fields.remove("name");
            }
        }
        "available_commands_update" => {
            if let Some(commands) = update["availableCommands"].as_array_mut() {
                for command in commands {
                    let Some(fields) = command.as_object_mut() else {
                        continue;
                    };
                    match fields.remove("input") {
                        None | Some(Value::Null) => {}
                        Some(input) => {
                            fields.insert(
                                "input".into(),
                                json!({ "type": "text", "hint": input["hint"] }),
                            );
                        }
                    }
                }
            }
        }
        _ => {}
    }
    notification
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_null_tool_name_is_unchanged_in_v1() {
        let normalized = normalize_v1(json!({
            "sessionId": "s",
            "update": { "sessionUpdate": "tool_call_update", "toolCallId": "t", "name": null },
        }));
        assert!(normalized["update"].get("name").is_none());
    }

    #[test]
    fn command_inputs_take_the_v2_form() {
        let normalized = normalize_v1(json!({
            "sessionId": "s",
            "update": {
                "sessionUpdate": "available_commands_update",
                "availableCommands": [
                    { "name": "a", "description": "", "input": { "hint": "path" } },
                    { "name": "b", "description": "", "input": null },
                ],
            },
        }));
        let commands = &normalized["update"]["availableCommands"];
        assert_eq!(
            commands[0]["input"],
            json!({ "type": "text", "hint": "path" })
        );
        assert!(commands[1].get("input").is_none());
    }
}
