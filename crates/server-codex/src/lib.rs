//! The Codex app-server client. Its newline framing is shared with the
//! provider bridge, while its child process and request lifetime are its own.

mod account;
mod adapter;
pub use adapter::{
    CodexAdapter, CodexHost, Compatibility, ExistingSpawn, ManagedSpawn, PrepareExisting,
    PrepareManaged, ReleaseManaged,
};
mod client;
mod failure;
pub mod installation;
pub mod managed_home;
pub mod managed_token;
pub mod methods;
pub mod provider;
mod session;
pub mod skill_roots;
pub mod turns;

pub use client::{Client, Error, Event, Incoming};

pub use session::Session;

/// How long the tests wait for what must come. It only stops a test that hangs, so it is far more
/// than a slow computer needs.
#[cfg(test)]
const PATIENCE: std::time::Duration = std::time::Duration::from_secs(60);
