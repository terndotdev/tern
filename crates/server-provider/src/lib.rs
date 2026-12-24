//! The adapter seam (`docs/bridge-to-rust.md`, step 18a): what every provider adapter sits
//! behind.
//!
//! - [`adapter`]: the [`ProviderAdapter`] and [`SessionRuntime`] traits, ported from
//!   `ProviderAdapter.ts`.
//! - [`event`]: what sessions report ([`ProviderEvent`]) and how it reaches the server
//!   ([`SessionEvent`]); [`error`]: why an adapter did not answer; [`adapter_error`]: upstream's
//!   tagged errors a Rust adapter fails with; [`schema`]: the entities it reports, as their
//!   schemas encode them.
//! - [`ids`]: the id allocator (`IdAllocator.ts`), so every adapter names its rows as upstream's
//!   does, from `tern-server-ids`, which the server's other areas use without the adapters.
//! - [`runtime_requests`]: the questions and approvals a session waits on.
//! - [`mcp_sessions`]: what an adapter reads of a thread's prepared MCP session.
//! - What every Rust adapter shares, ported from upstream's `shared` and `provider-core`
//!   packages: [`tool_activity`], [`tern_mcp_tools`], [`text_diff`] (jsdiff's patches),
//!   [`tool_output`], [`grep_output`], [`media_preview`], [`mcp_tool_presentation`],
//!   [`failure`] (a provider failure and its turn items), [`instructions`],
//!   [`selection_transition`], [`attachment_prompt`], [`instance_environment`], [`cli_args`],
//!   [`subagent_projection`] and
//!   [`model_options`] (a model selection against its options); [`js`] reads strings as
//!   JavaScript does, and [`semver`] compares versions as upstream does.
//! - [`custom_skills`]: the skills the user writes in tern, on disk where the agents read them;
//!   [`custom_hooks`]: the hooks the user writes in tern, in each agent's format;
//!   [`global_skills`]: each agent's own global skills, which the settings read and change.
//! - [`registry`]: which adapter runs each instance, and the one that refuses a driver tern does
//!   not run.

pub mod adapter;
pub mod adapter_error;
pub mod attachment_prompt;
pub mod cli_args;
pub mod custom_hooks;
pub mod custom_skills;
pub mod error;
pub mod event;
pub mod failure;
pub mod global_skills;
pub mod grep_output;
pub mod instance_environment;
pub mod instructions;
pub mod js;
pub mod mcp_sessions;
pub mod mcp_tool_presentation;
pub mod media_preview;
pub mod model_options;
pub mod notification;
pub mod registry;
pub mod runtime_requests;
pub mod schema;
pub mod selection_transition;
pub mod semver;
pub mod subagent_projection;
pub mod tern_mcp_tools;
pub mod text_diff;
pub mod tool_activity;
pub mod tool_output;

pub use adapter::{Answer, Opened, Operation, ProviderAdapter, SessionRuntime};
pub use error::AdapterError;
pub use event::{EventSink, ProviderEvent, SessionEvent};
pub use registry::Registry;
pub use runtime_requests::RuntimeRequests;
pub use tern_server_ids as ids;
