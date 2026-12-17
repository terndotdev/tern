//! ACP agents in Rust (`docs/bridge-to-rust.md`, step 18k): the generic ACP adapter
//! (`packages/provider-acp`) and the drivers built on it, on the client and the session model in
//! [`tern_server_acp_core`].
//!
//! - [`adapter`]: the generic ACP adapter.
//! - [`antigravity`]: what Antigravity's flavor of the adapter makes of agy's messages.
//! - [`mcp_bridge`]: how an agent reaches the thread's MCP server, as `tern-server` subcommands.
//! - [`probe`]: a check of a local agent, for its provider row.

pub mod adapter;
pub mod antigravity;
pub mod mcp_bridge;
pub mod probe;
