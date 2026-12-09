//! The Claude adapter in Rust (`docs/bridge-to-rust.md`, step 18n): what upstream's
//! `ClaudeAdapterV2.ts` makes of the Claude agent SDK, with the SDK itself in a small Node
//! program (`bridge/src/claude`) that only runs it.
//!
//! - [`adapter`]: the adapter the server's registry runs Claude's instances on.
//! - [`pipe`]: the SDK as the adapter reaches it, and the Node program behind it.
//! - [`model`]: the model catalog the adapter reads and a selection compiled into what Claude
//!   Code runs.
//! - [`query`]: the options a query starts with, read from the instance's settings, Claude's
//!   own settings files and the thread's runtime policy.
//! - [`usage`]: token usage and the usage limits sessions stream.
//!
//! It lands dormant: once the adapter is in, `tern-server` routes Claude's instances to it only
//! when `TERN_RUST_ADAPTERS` names `claude`, until the step's switch.

pub mod adapter;
pub mod model;
pub mod pipe;
pub mod query;
pub mod usage;
