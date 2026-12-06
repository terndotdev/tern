//! tern's server: the Rust port of upstream's server. It serves its own base
//! folder and database (`own`), with the provider bridge (`bridge`) hosting
//! upstream's provider adapters behind the adapter seam (`provider`).
//! `docs/server.md` has the plan.

pub mod orchestration;
pub mod own;

pub use tern_server_auth as auth;
pub use tern_server_bridge as bridge;
pub use tern_server_files as reads;
pub use tern_server_provider as provider;
pub use tern_server_store as store;
pub use tern_server_wire::envelope;
