//! Antigravity's subagents: which tool calls launch one, native or as a `swarm` worker, and what
//! they report.

use serde_json::Value;
use tern_server_acp_core::model::AcpToolCallState;
use tern_server_acp_core::model::js::js_trim;

use super::swarm::{
    AntigravitySwarmToolName, identify_swarm_tool_call, is_mcp_meta, read_tool_meta, trimmed,
};
use super::text::{TOOL_TEXT_LIMIT, bound_antigravity_tool_text};

const SUBAGENT_TITLES: [&str; 5] = [
    "Running start_subagent",
    "Run start_subagent?",
    "Running invoke_subagent",
    "Run invoke_subagent?",
    // agy 1.5 auto-approved calls.
    "Run invoke_subagent",
];

/// What `classifyAntigravitySubagentToolCall` finds a tool call is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AntigravitySubagentCall {
    /// A native subagent or a swarm worker launch.
    Subagent,
    /// The same name, reached as an MCP tool.
    Mcp,
}

/// `antigravitySwarmAddChildSessionId`: the conversation a swarm `add` started.
pub fn antigravity_swarm_add_child_session_id(tool_call: &AcpToolCallState) -> Option<String> {
    trimmed(tool_call.data.get("rawOutput"), "conversation_id")
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
}

/// `antigravitySwarmAddModel`: the model a swarm worker runs, from its output or its input.
pub fn antigravity_swarm_add_model(tool_call: &AcpToolCallState) -> Option<String> {
    ["rawOutput", "rawInput"].into_iter().find_map(|key| {
        trimmed(tool_call.data.get(key), "model")
            .filter(|model| !model.is_empty())
            .map(str::to_owned)
    })
}

/// `classifyAntigravitySubagentToolCall`: native Antigravity subagent and `swarm` worker launch
/// tool calls. `raw_payload` is the notification the call came in.
pub fn classify_antigravity_subagent_tool_call(
    tool_call: &AcpToolCallState,
    raw_payload: Option<&Value>,
) -> Option<AntigravitySubagentCall> {
    if tool_call
        .kind
        .as_deref()
        .is_some_and(|kind| kind != "other")
    {
        return None;
    }
    if let Some(swarm) = identify_swarm_tool_call(tool_call, raw_payload) {
        if swarm.tool != AntigravitySwarmToolName::Swarm {
            return None;
        }
        if swarm.mcp {
            return Some(AntigravitySubagentCall::Mcp);
        }
        return (swarm.action.map(|action| action.to_lowercase()).as_deref() == Some("add"))
            .then_some(AntigravitySubagentCall::Subagent);
    }
    if !tool_call
        .title
        .as_deref()
        .is_some_and(|title| SUBAGENT_TITLES.contains(&title))
    {
        return None;
    }
    Some(if is_mcp_meta(read_tool_meta(tool_call, raw_payload)) {
        AntigravitySubagentCall::Mcp
    } else {
        AntigravitySubagentCall::Subagent
    })
}

/// `antigravitySubagentOutput`: a subagent launch's text result, bounded.
pub fn antigravity_subagent_output(tool_call: &AcpToolCallState) -> Option<String> {
    let output = js_trim(tool_call.data.get("rawOutput")?.as_str()?);
    (!output.is_empty()).then(|| bound_antigravity_tool_text(output, TOOL_TEXT_LIMIT))
}
