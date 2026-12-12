//! tern-server's token usage (`server.getUsageSummary`, upstream's `apps/server/src/usage`):
//! Claude's and Codex's transcripts read into records ([`claude`], [`codex`],
//! [`transcript`]) and Antigravity's conversation databases ([`antigravity`]), the folders the provider instances name ([`sources`]), and the records
//! summed by day or hour, provider, model and folder ([`aggregate`], [`service`]).
//!
//! The parsing and summing touch no socket and no settings, so they are tested on fake
//! transcripts in a temporary folder. Prices are not read yet: a record is priced only by the
//! cost its provider reported, and the answer says the price table is unavailable.

pub mod aggregate;
pub mod antigravity;
pub mod claude;
pub mod codex;
pub mod record;
pub mod service;
pub mod sources;
pub mod transcript;

#[cfg(test)]
mod tests;

pub use service::{Usage, host_id};
