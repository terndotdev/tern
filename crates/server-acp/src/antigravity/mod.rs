//! Antigravity's ACP protocol helpers, ported from upstream's
//! `apps/server/src/provider/acp/AntigravityProtocol.ts` and `AntigravityEditLocation.ts`: what the
//! Antigravity flavor of the ACP adapter (`docs/bridge-to-rust.md`, step 18k) makes of agy's tool
//! calls and session updates. They are pure logic over the types the flavor's hooks take; only the
//! edit preview reads the file an edit changes.
//!
//! - [`text`]: bounded tool text and the marks a cut leaves.
//! - [`payload`]: tool payloads bounded to what a card keeps.
//! - [`edit_location`]: where an edit's snippets land in the file, as a unified diff.
//! - [`tool_call`]: a tool call's native command fields, data and edit previews.
//! - [`swarm`]: swarm board tools.
//! - [`session_update`]: tool call notifications with their payloads bounded.

pub mod edit_location;
pub mod payload;
pub mod session_update;
pub mod swarm;
pub mod text;
pub mod tool_call;

#[cfg(test)]
mod tests;

pub use edit_location::{
    AntigravityEditPatch, PreEditFileReader, antigravity_edit_patch, is_antigravity_snippet_patch,
    read_antigravity_pre_edit_file,
};
pub use payload::sanitize_antigravity_tool_payload;
pub use session_update::normalize_antigravity_session_update;
pub use swarm::AntigravitySwarmToolName;
pub use text::{
    TOOL_TEXT_LIMIT, TOOL_TEXT_TRUNCATED, bound_antigravity_tool_text, is_cut_antigravity_tool_text,
};
pub use tool_call::{
    antigravity_command_outlives_prompt, antigravity_tool_outlives_prompt,
    normalize_antigravity_tool_call, normalize_antigravity_tool_call_with,
};
