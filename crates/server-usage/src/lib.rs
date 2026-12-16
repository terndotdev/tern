//! tern-server's token usage (`server.getUsageSummary`, upstream's `apps/server/src/usage`):
//! Claude's and Codex's transcripts read into records ([`claude`], [`codex`],
//! [`transcript`]) and Antigravity's conversation databases ([`antigravity`]), the folders the provider instances name ([`sources`]), and the records
//! summed by day or hour, provider, model and folder ([`aggregate`], [`service`]).
//!
//! The scan is tested on fake transcripts in a temporary folder. API estimates use the public
//! LiteLLM price table, fetched independently of the scan and cached in server state.

#![warn(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

pub mod aggregate;
pub mod antigravity;
mod cache;
pub mod claude;
pub mod codex;
mod history;
mod parallel;
mod price_catalog;
mod pricing;
pub mod record;
pub mod service;
pub mod sources;
pub mod transcript;

#[cfg(test)]
mod tests;

pub use service::{Usage, host_id};
