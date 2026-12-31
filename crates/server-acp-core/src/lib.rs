//! What every ACP agent of tern's runs on (`docs/bridge-to-rust.md`, step 18k): the client of the
//! Agent Client Protocol, what its messages mean, and the traits a driver implements for the
//! adapter.
//!
//! The client is tern's own rather than the `agent-client-protocol` crate's: upstream's runtime
//! reads and forwards the raw messages (request ids from 2^30, the agent's updates as it sent
//! them, whether an answer reached the agent), which a typed client hides.
//!
//! The adapter (`tern-server-acp-adapter`) and a driver's flavor of it
//! (`tern-server-acp-antigravity`) stand on this crate and not on each other.
//!
//! - [`flavor`]: the hooks a driver adds to the adapter, and what a driver gives it.
//! - [`capabilities`]: what a session can do.
//! - [`errors`]: the errors the adapter fails with.
//! - [`rpc`]: the agent's process and the JSON-RPC connection on its stdio.
//! - [`handshake`]: `initialize` and authentication.
//! - [`runtime`]: one agent process and its root session.
//! - [`model`]: what the agent's notifications and requests mean.
//! - [`policy`]: what the client lets an agent do on its own.
//! - [`elicitation`]: an agent's form questions.
//! - [`session_config`]: the session's options as the composer offers them.
//! - [`stderr`]: what the agent writes to stderr, as error reports show it.

pub mod capabilities;
pub mod elicitation;
pub mod errors;
pub mod flavor;
pub mod handshake;
pub mod model;
pub mod policy;
pub mod rpc;
pub mod runtime;
pub mod session_config;
pub mod stderr;

#[cfg(any(test, feature = "testing"))]
pub mod testing;

/// How long the tests wait for what must come. It only stops a test that hangs, so it is far more
/// than a slow computer needs.
#[cfg(test)]
const PATIENCE: std::time::Duration = std::time::Duration::from_secs(60);
