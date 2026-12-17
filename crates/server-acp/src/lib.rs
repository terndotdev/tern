//! ACP agents in Rust (`docs/bridge-to-rust.md`, step 18k): the client of the Agent Client
//! Protocol, the generic ACP adapter (`packages/provider-acp`) and the drivers built on it.
//!
//! The client is tern's own rather than the `agent-client-protocol` crate's: upstream's runtime
//! reads and forwards the raw messages (request ids from 2^30, the agent's updates as it sent
//! them, whether an answer reached the agent), which a typed client hides.
//!
//! - [`adapter`]: the generic ACP adapter.
//! - [`antigravity`]: what Antigravity's flavor of the adapter makes of agy's messages.
//! - [`flavor`]: the hooks a driver adds to the adapter, and what a driver gives it.
//! - [`capabilities`]: what a session can do.
//! - [`errors`]: the errors the adapter fails with.
//! - [`rpc`]: the agent's process and the JSON-RPC connection on its stdio.
//! - [`handshake`]: `initialize` and authentication.
//! - [`mcp_bridge`]: how an agent reaches the thread's MCP server, as `tern-server` subcommands.
//! - [`runtime`]: one agent process and its root session.
//! - [`model`]: what the agent's notifications and requests mean.
//! - [`probe`]: a check of a local agent, for its provider row.
//! - [`policy`]: what the client lets an agent do on its own.
//! - [`elicitation`]: an agent's form questions.
//! - [`session_config`]: the session's options as the composer offers them.
//! - [`stderr`]: what the agent writes to stderr, as error reports show it.

pub mod adapter;
pub mod antigravity;
pub mod capabilities;
pub mod elicitation;
pub mod errors;
pub mod flavor;
pub mod handshake;
pub mod mcp_bridge;
pub mod model;
pub mod policy;
pub mod probe;
pub mod rpc;
pub mod runtime;
pub mod session_config;
pub mod stderr;

#[cfg(any(test, feature = "testing"))]
pub mod testing;
