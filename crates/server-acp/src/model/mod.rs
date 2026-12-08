//! The runtime model of an ACP session, ported from upstream's
//! `packages/provider-acp/src/server/runtimeModel.ts`: what the adapter makes of the agent's
//! notifications and requests. ACP objects stay `serde_json::Value`s as sent (after the compat
//! decode), so what is persisted matches upstream byte for byte.
//!
//! - [`tool_call`]: [`AcpToolCallState`], how a notification becomes one and how updates merge.
//! - [`tool_output`]: the output a tool call keeps, cut to a tail, and its card content.
//! - [`emission`]: which tool call updates are sent on and which are coalesced.
//! - [`mcp_identity`]: the MCP server and tool behind a tool call.
//! - [`session_update`]: [`parse_session_update_event`] and the events it gives.
//! - [`content`]: the text a content block shows.
//! - [`config`]: config option lookups and session modes.
//! - [`replay`]: session load replay and the load response made up from the initialize response.
//! - [`js`]: strings and JSON values read as JavaScript reads them.

pub mod config;
pub mod content;
pub mod emission;
pub mod js;
pub mod mcp_identity;
pub mod replay;
pub mod session_update;
pub mod tool_call;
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
pub use mcp_identity::{AcpMcpToolCallIdentity, extract_mcp_tool_call_identity};
pub use replay::{
    SessionLoadGate, session_model_state_from_initialize,
    session_update_counts_as_load_replay_activity, session_update_is_replay,
    synthetic_load_session_response_from_initialize, wait_for_session_load_replay_idle,
};
pub use session_update::{
    AcpParsedSessionEvent, AcpPlanStep, AcpPlanStepStatus, AcpPlanUpdate, EmbeddedTerminalIds,
    ParsedSessionUpdate, embedded_terminal_ids_from_session_update, parse_session_update_event,
};
pub use tool_call::{AcpToolCallState, AcpToolCallStatus, OutputIdentity, merge_tool_call_state};
