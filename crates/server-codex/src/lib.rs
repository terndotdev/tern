//! The Codex app-server client. Its newline framing is shared with the
//! provider bridge, while its child process and request lifetime are its own.

#![warn(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod account;
mod adapter;
pub use adapter::{
    CodexAdapter, CodexHost, Compatibility, ExistingSpawn, ManagedSpawn, PrepareExisting,
    PrepareManaged, ReleaseManaged,
};
mod client;
mod failure;
pub mod installation;
#[cfg(unix)]
pub mod managed_home;
pub mod managed_token;
pub mod methods;
pub mod provider;
mod session;
pub mod turns;

pub use client::{Client, Error, Event, Incoming};

pub use session::Session;
