//! tern's server: the Rust port of upstream's server. It serves its own base
//! folder and database (`own`), with the provider adapters behind the adapter
//! seam (`provider`). `bridge` is the JSON-RPC codec, peer and Node process
//! handling that the Claude SDK pipe, Codex's app-server client and the ACP
//! client use.
//! `docs/server.md` has the plan.

pub mod orchestration;
pub mod own;

/// How long the tests wait for what must come. It only stops a test that hangs, so it is far more
/// than a slow computer needs.
#[cfg(test)]
const PATIENCE: std::time::Duration = std::time::Duration::from_secs(60);

pub use tern_server_auth as auth;
pub use tern_server_bridge as bridge;
pub use tern_server_files as reads;
pub use tern_server_provider as provider;
pub use tern_server_store as store;
pub use tern_server_wire::envelope;
