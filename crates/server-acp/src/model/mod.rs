//! The runtime model of an ACP session, ported from upstream's
//! `packages/provider-acp/src/server/runtimeModel.ts`: what the adapter makes of the agent's
//! notifications and requests. ACP objects stay `serde_json::Value`s as sent (after the compat
//! decode), so what is persisted matches upstream byte for byte.
//!
//! - [`tool_call`]: [`AcpToolCallState`], how a notification becomes one and how updates merge.
//! - [`tool_output`]: the output a tool call keeps, cut to a tail, and its card content.
//! - [`emission`]: which tool call updates are sent on and which are coalesced.
//! - [`mcp_identity`]: the MCP server and tool behind a tool call.
//! - [`content`]: the text a content block shows.
//! - [`js`]: strings and JSON values read as JavaScript reads them.

pub mod content;
pub mod emission;
pub mod js;
pub mod mcp_identity;
pub mod tool_call;
pub mod tool_output;

pub use content::acp_content_block_display_text;
pub use emission::{
    AcpToolCallEmitDecision, AcpToolCallEmitDecisionInput, decide_tool_call_update_emission,
    tool_call_progress_length, tool_call_visible_output_changed,
};
pub use mcp_identity::{AcpMcpToolCallIdentity, extract_mcp_tool_call_identity};
pub use tool_call::{AcpToolCallState, AcpToolCallStatus, OutputIdentity, merge_tool_call_state};
