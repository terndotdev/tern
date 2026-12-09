//! The turn's tool calls: started from the assistant's `tool_use` blocks, settled by the
//! results that answer them, and ended with the turn (`ensureToolCallStarted`, `startToolCall`,
//! `settleToolCall` and `endToolCalls`).
//!
//! Subagents, task lists, MCP apps and the output tail of background tasks come with
//! later steps; until then a subagent's calls show on the turn, as upstream shows a call whose
//! subagent it does not know.

use serde_json::{Value, json};
use tern_server_provider::event::ProviderEvent;

use super::state::{ActiveTurn, ToolCall};
use super::{Session, now};
use crate::adapter::instance::DRIVER;
use crate::adapter::tool::{self, Artifacts, Output, TurnRefs};

impl Session {
    fn emit_tool(
        &self,
        turn: &ActiveTurn,
        call: &ToolCall,
        output: &Output,
        status: &str,
        updated_at: &str,
        non_execution_kind: Option<&str>,
    ) {
        let refs = TurnRefs {
            thread_id: turn.thread_id(),
            run_id: turn.run_id(),
            root_node_id: turn.root_node_id(),
            provider_thread_id: turn.provider_thread_id(),
            provider_turn_id: &turn.provider_turn_id,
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

    /// `ensureToolCallStarted`: the call's row, started once. A later frame with the call's
    /// display name and icon redraws it.
    pub(crate) fn ensure_tool_started(
        &self,
        turn: &mut ActiveTurn,
        native_item_id: &str,
        tool_name: &str,
        input: Value,
        presentation: Option<Value>,
    ) {
        if let Some(existing) = turn.tool_calls.get_mut(native_item_id) {
            if presentation.is_none() || existing.presentation.is_some() {
                return;
            }
            existing.presentation = presentation;
            let call = existing.clone();
            self.emit_tool(turn, &call, &Output::None, "running", &now(), None);
            return;
        }
        let ordinal = turn.item_ordinal(native_item_id);
        let call = ToolCall {
            native_item_id: native_item_id.to_owned(),
            tool_name: tool_name.to_owned(),
            classification: tool::classify(tool_name),
            input,
            ordinal,
            started_at: now(),
            presentation,
        };
        self.emit_tool(
            turn,
            &call,
            &Output::None,
            "running",
            &call.started_at,
            None,
        );
        turn.tool_calls.insert(native_item_id.to_owned(), call);
    }

    /// The calls an assistant frame starts and the results a frame carries.
    pub(crate) fn read_tool_frames(&self, turn: &mut ActiveTurn, message: &Value) {
        let parent = tool::parent_tool_use_id(message).map(str::to_owned);
        let presentations = tool::presentations(message);
        for block in tool::tool_use_blocks(message) {
            let (Some(id), Some(name)) = (block["id"].as_str(), block["name"].as_str()) else {
                continue;
            };
            let presentation = presentations.get(id).cloned().unwrap_or_else(|| {
                tern_server_provider::mcp_tool_presentation::mcp_tool_presentation(
                    &json!({ "toolName": tool::presented_tool_name(name) }),
                )
            });
            self.ensure_tool_started(turn, id, name, block["input"].clone(), Some(presentation));
            self.release_held_plan(turn, id);
        }
        for (block, output) in tool::result_entries(message) {
            let Some(id) = block["tool_use_id"].as_str() else {
                continue;
            };
            // A foreground fork's stream opens with a placeholder result for its own launch.
            if parent.as_deref() == Some(id) {
                continue;
            }
            if !turn.tool_calls.contains_key(id) {
                self.ensure_tool_started(
                    turn,
                    id,
                    tool::tool_name_from_result(&block),
                    json!({}),
                    None,
                );
            }
            self.settle_tool(turn, id, message, &block, &output);
        }
    }

    /// `settleToolCall`: the call ends as its result says. A call the user refused while tern
    /// was stopping the turn was stopped, not failed.
    fn settle_tool(
        &self,
        turn: &mut ActiveTurn,
        id: &str,
        message: &Value,
        block: &Value,
        output: &Output,
    ) {
        let Some(call) = turn.tool_calls.remove(id) else {
            return;
        };
        let kind = tool::non_execution_kind(message, id);
        let stopped = kind.as_deref() == Some("user-rejected") && turn.interrupted;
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
        self.emit_tool(turn, &call, output, status, &now(), kind.as_deref());
    }

    /// `endToolCalls`: the calls a turn leaves open end with it; a completed turn's never
    /// answered, so they failed.
    pub(crate) fn end_tool_calls(&self, turn: &mut ActiveTurn, status: &str, completed_at: &str) {
        let status = if status == "completed" {
            "failed"
        } else {
            status
        };
        let mut calls: Vec<ToolCall> = turn.tool_calls.drain().map(|(_, call)| call).collect();
        calls.sort_by_key(|call| call.ordinal);
        for call in calls {
            self.emit_tool(turn, &call, &Output::None, status, completed_at, None);
        }
    }
}
