//! tern's server: the Rust port of upstream's server. It serves its own base
//! folder and database (`own`), with the provider adapters behind the adapter
//! seam (`provider`). `bridge` is the JSON-RPC codec, peer and Node process
//! handling that the Claude SDK pipe, Codex's app-server client and the ACP
//! client use.
//! `docs/server.md` has the plan.

#![warn(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

pub mod orchestration;
pub mod own;

pub use tern_server_auth as auth;
pub use tern_server_bridge as bridge;
pub use tern_server_files as reads;
pub use tern_server_provider as provider;
pub use tern_server_store as store;
pub use tern_server_wire::envelope;
