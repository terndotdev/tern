//! The generic ACP adapter (`makeAcpAdapterV2` in `packages/provider-acp/src/server/adapter.ts`,
//! as `provider-acp-registry` configures it for a local agent), landing in slices.
//!
//! - [`tool_item`]: the turn item a tool call shows as.
//! - [`capabilities`]: what the adapter reports it can do.
//! - [`host`]: what the server lends the adapter.
//! - [`instance`]: which `acpRegistry` instances the Rust adapter runs, and how.
//! - [`mcp`]: the MCP servers an agent is offered.
//! - `session`: one session: its start, configuration and prompts so far.
//! - `schema` and `errors`: events and errors as the bridge encodes them.

// The session that uses these lands in the next slices; this goes once it does.
#![allow(dead_code, unused_imports)]

pub mod capabilities;
pub(crate) mod errors;
pub mod host;
pub mod instance;
pub mod mcp;
pub(crate) mod schema;
pub(crate) mod session;
pub mod tool_item;

pub use host::{AcpHost, AttachmentPath, InstanceSettings};
pub use mcp::SelfInvocation;
