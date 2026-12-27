//! Antigravity's ACP protocol helpers, ported from upstream's
//! `apps/server/src/provider/acp/AntigravityProtocol.ts` and `AntigravityEditLocation.ts`: what the
//! Antigravity flavor of the ACP adapter (`docs/bridge-to-rust.md`, step 18k) makes of agy's tool
//! calls, permission requests, questions and session updates, and what the driver sets around it.
//! They are pure logic over the types the flavor's hooks take; the edit preview, the prompt's
//! attachments and the agent's client reads read files.
//!
//! - [`text`]: bounded tool text and the marks a cut leaves.
//! - [`payload`]: tool payloads bounded to what a card keeps.
//! - [`edit_location`]: where an edit's snippets land in the file, as a unified diff.
//! - [`tool_call`]: a tool call's native command fields, data and edit previews.
//! - [`swarm`]: swarm board tools.
//! - [`subagents`]: subagent launches, native or as swarm workers.
//! - [`requests`]: approvals, native questions and `ask_question` forms.
//! - [`session_update`]: bounded notifications, served reads and `update_steps` plans.
//! - [`support`]: version gates, runtime options, permission and session modes, and the model a
//!   session runs (`AntigravityAcpSupport.ts`).
//! - [`prompt`]: a message's prompt blocks with its attachments (`buildAntigravityPrompt`).
//! - [`client_files`]: the files the agent reads through tern (`AntigravityClientFiles.ts`).
//! - [`native`]: what agy keeps on disk: session steps, children's transcripts and inboxes.
//! - [`auth`]: the sign-in link agy prints, which fails a session's start as "sign in first".
//! - [`login`]: `agy acp --login`, which signs a profile in with a code a person pastes back.
//! - [`local`]: the instance's settings, and the existing mode's `agy acp`.
//! - [`local_auth`]: the existing CLI account in the system store or a file.
//! - [`profile`]: a managed instance's private profile, environment and browser helper.
//! - [`setup`]: the runtimes the provider registry starts for itself.
//! - [`host`]: what the flavor asks of the provider registry and tells it.
//! - [`driver`]: the instances that run on the flavor, as the adapter asks for them.
//! - `flavor`: the adapter's Antigravity flavor, every hook on the helpers above.

pub mod auth;
pub mod client_files;
pub mod driver;
pub mod edit_location;
mod flavor;
pub mod host;
pub mod local;
pub mod local_auth;
pub mod login;
pub mod native;
pub mod payload;
pub mod profile;
pub mod prompt;
pub mod requests;
pub mod session_update;
pub mod setup;
pub mod subagents;
pub mod support;
pub mod swarm;
pub mod text;
pub mod tool_call;
pub mod usage_environment;

#[cfg(test)]
mod tests;

pub use client_files::read_antigravity_client_text_file;
pub use edit_location::{
    AntigravityEditPatch, PreEditFileReader, antigravity_edit_patch, is_antigravity_snippet_patch,
    read_antigravity_pre_edit_file,
};
pub use payload::sanitize_antigravity_tool_payload;
pub use prompt::{AttachmentFiles, DiskAttachments, build_antigravity_prompt};
pub use requests::{
    antigravity_approval_options, extract_antigravity_elicitation_form,
    extract_antigravity_user_input_question, is_antigravity_user_input_request,
    make_antigravity_user_input_response,
};
pub use session_update::{
    AntigravityReadRepair, AntigravityUpdateStepsPlans, ServedRead,
    normalize_antigravity_session_update,
};
pub use subagents::{
    AntigravitySubagentCall, antigravity_subagent_output, antigravity_swarm_add_child_session_id,
    antigravity_swarm_add_model, classify_antigravity_subagent_tool_call,
};
pub use support::{
    ANTIGRAVITY_DEFAULT_MODEL, AntigravityModelSelection, AntigravityRuntimeOptions,
    AntigravitySignIn, antigravity_appends_system_prompt, antigravity_model_options,
    antigravity_model_selection, antigravity_own_approval_tool, antigravity_permission_disposition,
    antigravity_permission_mode, antigravity_runtime_mode_for_session_mode,
    antigravity_runtime_options, antigravity_serves_tern, antigravity_session_meta,
    antigravity_session_mode, antigravity_steers_with_prompt, antigravity_thinking_config,
};
pub use swarm::AntigravitySwarmToolName;
pub use text::{
    TOOL_TEXT_LIMIT, TOOL_TEXT_TRUNCATED, bound_antigravity_tool_text, is_cut_antigravity_tool_text,
};
pub use tool_call::{
    antigravity_command_outlives_prompt, antigravity_tool_outlives_prompt,
    normalize_antigravity_tool_call, normalize_antigravity_tool_call_with,
};
