//! The tool calls: started from the assistant's `tool_use` blocks, settled by the results that
//! answer them, and ended with the turn (`ensureToolCallStarted`, `startToolCall`,
//! `settleToolCall` and `endToolCalls`).
//!
//! A root call shows on the turn; a subagent's call shows in its child thread and outlives the
//! turn with its subagent. An `Agent` call shows as the subagent it starts, not as a call.
//!
//! Task lists, MCP apps and the output tail of background tasks come with later steps.

use serde_json::{Value, json};
use tern_server_provider::event::ProviderEvent;

use super::state::{ActiveTurn, Place, State, ToolCall};
use super::{Session, now};
use crate::adapter::instance::DRIVER;
use crate::adapter::tool::{self, Artifacts, Output, TurnRefs};

/// A call of the turn or of a subagent, by id (`findToolCall`).
fn find_call<'a>(state: &'a State, id: &str) -> Option<&'a ToolCall> {
    state
        .active_turn
        .as_ref()
        .and_then(|turn| turn.tool_calls.get(id))
        .or_else(|| state.subagent_tool_calls.get(id))
}

impl Session {
    /// The call's node and row, where it shows.
    fn emit_tool(
        &self,
        turn: Option<&ActiveTurn>,
        call: &ToolCall,
        output: &Output,
        status: &str,
        updated_at: &str,
        non_execution_kind: Option<&str>,
    ) {
        let (thread_id, run_id, root_node_id, provider_thread_id, provider_turn_id) =
            match (&call.place, turn) {
                (Place::Turn, Some(turn)) => (
                    turn.thread_id().to_owned(),
                    turn.run_id().clone(),
                    turn.root_node_id().clone(),
                    Some(turn.provider_thread_id()),
                    Some(turn.provider_turn_id.as_str()),
                ),
                (Place::Turn, None) => return,
                (
                    Place::Child {
                        thread_id,
                        root_node_id,
                    },
                    _,
                ) => (
                    thread_id.clone(),
                    Value::Null,
                    json!(root_node_id),
                    None,
                    None,
                ),
            };
        let refs = TurnRefs {
            thread_id: &thread_id,
            run_id: &run_id,
            root_node_id: &root_node_id,
            provider_thread_id,
            provider_turn_id,
        };
        let (node, item) = tool::build(&Artifacts {
            turn: &refs,
            native_item_id: &call.native_item_id,
            tool_name: &call.tool_name,
            classification: &call.classification,
            input: &call.input,
            ordinal: call.ordinal,
            output,
            status,
            started_at: &call.started_at,
            updated_at,
            presentation: call.presentation.as_ref(),
            non_execution_kind,
        });
        self.emit(ProviderEvent::NodeUpdated {
            driver: DRIVER.into(),
            node,
        });
        self.emit_turn_item(item);
    }

    /// `ensureToolCallStarted`: the call's row, started once, in the child thread of the
    /// subagent whose call `parent_tool_use_id` is, else on the turn. A later frame with the
    /// call's display name and icon redraws it.
    pub(crate) fn ensure_tool_started(
        &self,
        state: &mut State,
        native_item_id: &str,
        tool_name: &str,
        input: Value,
        presentation: Option<Value>,
        parent_tool_use_id: Option<&str>,
    ) {
        if let Some(existing) = find_call(state, native_item_id) {
            if presentation.is_none() || existing.presentation.is_some() {
                return;
            }
            let mut call = existing.clone();
            call.presentation = presentation;
            self.emit_tool(
                state.active_turn.as_ref(),
                &call,
                &Output::None,
                "running",
                &now(),
                None,
            );
            self.keep_call(state, call);
            return;
        }
        let subagent = parent_tool_use_id
            .and_then(|parent| self.subagent_task_of(state, parent))
            .and_then(|task_id| state.subagents.get_mut(&task_id));
        let (place, ordinal) = match subagent {
            Some(subagent) => (subagent.place(), subagent.next_ordinal()),
            None => {
                let Some(turn) = state.active_turn.as_mut() else {
                    return;
                };
                (Place::Turn, turn.item_ordinal(native_item_id))
            }
        };
        let call = ToolCall {
            place,
            native_item_id: native_item_id.to_owned(),
            tool_name: tool_name.to_owned(),
            classification: tool::classify(tool_name),
            input,
            ordinal,
            started_at: now(),
            presentation,
        };
        self.emit_tool(
            state.active_turn.as_ref(),
            &call,
            &Output::None,
            "running",
            &call.started_at,
            None,
        );
        self.keep_call(state, call);
    }

    /// Keeps a running call where it shows.
    fn keep_call(&self, state: &mut State, call: ToolCall) {
        let id = call.native_item_id.clone();
        match call.place {
            Place::Turn => {
                if let Some(turn) = state.active_turn.as_mut() {
                    turn.tool_calls.insert(id, call);
                }
            }
            Place::Child { .. } => {
                state.subagent_tool_calls.insert(id, call);
            }
        }
    }

    /// The calls an assistant frame starts and the results a frame carries.
    pub(crate) fn read_tool_frames(&self, state: &mut State, message: &Value) {
        let parent = tool::parent_tool_use_id(message).map(str::to_owned);
        let presentations = tool::presentations(message);
        for block in tool::tool_use_blocks(message) {
            let (Some(id), Some(name)) = (block["id"].as_str(), block["name"].as_str()) else {
                continue;
            };
            if name == "Agent" {
                self.remember_launch(state, id, &block["input"], parent.as_deref());
                continue;
            }
            let presentation = presentations.get(id).cloned().unwrap_or_else(|| {
                tern_server_provider::mcp_tool_presentation::mcp_tool_presentation(
                    &json!({ "toolName": tool::presented_tool_name(name) }),
                )
            });
            self.ensure_tool_started(
                state,
                id,
                name,
                block["input"].clone(),
                Some(presentation),
                parent.as_deref(),
            );
            if let Some(turn) = state.active_turn.as_mut() {
                self.release_held_plan(turn, id);
            }
        }
        for (block, output) in tool::result_entries(message) {
            let Some(id) = block["tool_use_id"].as_str() else {
                continue;
            };
            // A foreground fork's stream opens with a placeholder result for its own launch.
            if parent.as_deref() == Some(id) {
                continue;
            }
            // An `Agent` call's result reports on its subagent, which never ran as a call.
            if find_call(state, id).is_none() && self.subagent_task_of(state, id).is_some() {
                self.settle_subagent_launch(state, id, &block, &output);
                continue;
            }
            if find_call(state, id).is_none() {
                self.ensure_tool_started(
                    state,
                    id,
                    tool::tool_name_from_result(&block),
                    json!({}),
                    None,
                    parent.as_deref(),
                );
            }
            self.settle_tool(state, id, message, &block, &output);
        }
    }

    /// `settleToolCall`: the call ends as its result says. A call the user refused while tern
    /// was stopping the turn was stopped, not failed.
    fn settle_tool(
        &self,
        state: &mut State,
        id: &str,
        message: &Value,
        block: &Value,
        output: &Output,
    ) {
        let call = state
            .active_turn
            .as_mut()
            .and_then(|turn| turn.tool_calls.remove(id))
            .or_else(|| state.subagent_tool_calls.remove(id));
        let Some(call) = call else {
            return;
        };
        let interrupted = state
            .active_turn
            .as_ref()
            .is_some_and(|turn| turn.interrupted);
        let kind = tool::non_execution_kind(message, id);
        let stopped = kind.as_deref() == Some("user-rejected") && interrupted;
        let status = match kind.as_deref() {
            Some(kind @ ("cancelled" | "interrupted")) => kind,
            _ if tool::is_result_error(block) => {
                if stopped {
                    "interrupted"
                } else {
                    "failed"
                }
            }
            _ => "completed",
        };
        self.emit_tool(
            state.active_turn.as_ref(),
            &call,
            output,
            status,
            &now(),
            kind.as_deref(),
        );
    }

    /// `endToolCalls`: the calls left open end as `status`; a completed turn's were never
    /// answered, so they failed.
    pub(crate) fn end_tool_calls(
        &self,
        turn: Option<&ActiveTurn>,
        calls: Vec<ToolCall>,
        status: &str,
        completed_at: &str,
    ) {
        let status = if status == "completed" {
            "failed"
        } else {
            status
        };
        let mut calls = calls;
        calls.sort_by_key(|call| call.ordinal);
        for call in calls {
            self.emit_tool(turn, &call, &Output::None, status, completed_at, None);
        }
    }

    /// The turn's own calls, ended with it.
    pub(crate) fn end_turn_tool_calls(
        &self,
        turn: &mut ActiveTurn,
        status: &str,
        completed_at: &str,
    ) {
        let calls: Vec<ToolCall> = turn.tool_calls.drain().map(|(_, call)| call).collect();
        self.end_tool_calls(Some(turn), calls, status, completed_at);
    }
}
