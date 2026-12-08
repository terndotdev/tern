//! The instructions tern gives agents along with their prompts. Every string is upstream's,
//! character for character, since agents and the stored prompts read them, but for the app's
//! name: "T3 Code" reads "tern", as the packed bridge rewrites it (`tern:app-name` in
//! `bridge/pack.config.ts`).
//!
//! - [`orchestration`]: T3's tools, browser, devices and interaction modes, ported from
//!   `packages/provider-core/src/server/orchestrationInstructions.ts`.
//! - [`runtime`]: the runtime identity, pull request linking, agent feedback and workspace folder
//!   blocks, ported from `packages/provider-core/src/server/runtimeInstructions.ts`.

pub mod orchestration;
pub mod runtime;

pub use orchestration::{
    T3_CODE_BROWSER_TOOL_INSTRUCTIONS, T3_CODE_DEVICE_TOOL_INSTRUCTIONS,
    T3_CODE_DEVICE_TOOL_INSTRUCTIONS_WITH_TOOL_SEARCH, T3_CODE_ORCHESTRATION_INSTRUCTIONS,
    T3AcpInstructionState, T3OrchestrationPromptInput, t3_acp_prompt_with_instructions,
    t3_code_orchestration_sections, t3_orchestration_prompt, t3_orchestration_system_prompt,
};
pub use runtime::{
    PULL_REQUEST_LINKING_INSTRUCTIONS, RuntimeInstructionsInput, agent_feedback_instructions,
    build_runtime_instructions, build_workspace_instructions,
};
