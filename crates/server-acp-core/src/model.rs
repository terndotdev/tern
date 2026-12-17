//! The runtime model of an ACP session, ported from upstream's
//! `packages/provider-acp/src/server/runtimeModel.ts`: what the adapter makes of the agent's
//! notifications and requests. ACP objects stay `serde_json::Value`s as sent (after the compat
//! decode), so what is persisted matches upstream byte for byte.
//!
//! - [`tool_call`]: [`AcpToolCallState`], how a notification becomes one and how updates merge.
//! - [`tool_output`]: the output a tool call keeps, cut to a tail, and its card content.
//! - [`emission`]: which tool call updates are sent on and which are coalesced.
//! - [`mcp_identity`]: the MCP server and tool behind a tool call.
//! - [`permission`]: what a permission request asks about, what an id-only request takes from its
//!   tracked call, and tool calls with a dropped notification.
//! - [`session_update`]: [`parse_session_update_event`] and the events it gives.
//! - [`tool_diff`]: the file changes a tool call names and the patch it shows.
//! - [`image`]: the image type a file's first bytes show.
//! - [`content`]: the text a content block shows.
//! - [`terminal`]: agent-owned terminals.
//! - [`config`]: config option lookups and session modes.
//! - [`replay`]: session load replay and the load response made up from the initialize response.
//! - [`js`]: strings and JSON values read as JavaScript reads them.

pub mod config;
pub mod content;
pub mod emission;
pub mod image;
pub mod js;
pub mod mcp_identity;
pub mod permission;
pub mod replay;
pub mod session_update;
pub mod terminal;
pub mod tool_call;
pub mod tool_diff;
pub mod tool_output;

pub use config::{
    AcpSessionMode, AcpSessionModeState, collect_session_config_option_values, config_options_of,
    extract_model_config_id, find_model_config_option, find_session_config_option,
    parse_session_mode_state,
};
pub use content::acp_content_block_display_text;
pub use emission::{
    AcpToolCallEmitDecision, AcpToolCallEmitDecisionInput, decide_tool_call_update_emission,
    tool_call_progress_length, tool_call_visible_output_changed,
};
pub use image::image_mime_type_from_bytes;
pub use mcp_identity::{AcpMcpToolCallIdentity, extract_mcp_tool_call_identity};
pub use permission::{
    AcpPermissionRequest, AcpUnreadToolCalls, MAX_UNREAD_TOOL_CALLS, UnreadToolCallUpdate,
    parse_permission_request, unread_tool_call_update, with_tracked_changed_paths,
    with_tracked_permission_tool_call, with_unknown_changed_paths,
};
pub use replay::{
    SessionLoadGate, session_model_state_from_initialize,
    session_update_counts_as_load_replay_activity, session_update_is_replay,
    synthetic_load_session_response_from_initialize, wait_for_session_load_replay_idle,
};
pub use session_update::{
    AcpParsedSessionEvent, AcpPlanStep, AcpPlanStepStatus, AcpPlanUpdate, EmbeddedTerminalIds,
    ParsedSessionUpdate, embedded_terminal_ids_from_session_update, parse_session_update_event,
};
pub use terminal::{
    AcpAgentTerminalState, MAX_AGENT_TERMINAL_OUTPUT_CHARS, apply_acp_agent_terminal_update,
};
pub use tool_call::{AcpToolCallState, AcpToolCallStatus, merge_tool_call_state};
pub use tool_diff::{
    acp_tool_call_diff_patch, acp_tool_call_diff_unpreviewable, acp_tool_call_snippet_edit,
    structured_file_changes,
};
