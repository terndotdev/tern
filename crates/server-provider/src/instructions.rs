//! The instructions tern gives agents along with their prompts. Every string is upstream's,
//! character for character, since agents and the stored prompts read them, but for the app's
//! name: "T3 Code" reads "tern", as the packed bridge rewrites it (`tern:app-name` in
//! `bridge/pack.config.ts`).
//!
//! - [`orchestration`]: tern's tools, browser, devices and interaction modes, ported from
//!   `packages/provider-core/src/server/orchestrationInstructions.ts`.
//! - [`runtime`]: the runtime identity, pull request linking, agent feedback and workspace folder
//!   blocks, ported from `packages/provider-core/src/server/runtimeInstructions.ts`.

pub mod orchestration;
pub mod runtime;

pub use orchestration::{
    TERN_BROWSER_TOOL_INSTRUCTIONS, TERN_DEVICE_TOOL_INSTRUCTIONS,
    TERN_DEVICE_TOOL_INSTRUCTIONS_WITH_TOOL_SEARCH, TERN_ORCHESTRATION_INSTRUCTIONS,
    TernAcpInstructionState, TernOrchestrationPromptInput, keeps_native_subagents,
    tern_acp_prompt_with_instructions, tern_orchestration_instructions, tern_orchestration_prompt,
    tern_orchestration_sections, tern_orchestration_system_prompt,
};
pub use runtime::{
    PULL_REQUEST_LINKING_INSTRUCTIONS, RuntimeInstructionsInput, SCRATCH_WORKSPACE_INSTRUCTIONS,
    agent_feedback_instructions, build_runtime_instructions, build_scratch_instructions,
    build_workspace_instructions,
};
