//! What a Claude query starts with (`makeClaudeQueryOptions` and what it reads in
//! `ClaudeAdapterV2.ts`).
//!
//! - [`cli_args`]: the instance's launch arguments, as the Claude CLI reads them.
//! - [`policy`]: the runtime policy as Claude's permission mode and tools, and which modes
//!   Claude's settings turn off.
//! - [`settings`]: the Claude home, its settings files, and the launch arguments the adapter
//!   reads itself.
//! - [`options`]: the options the SDK's `query()` takes.

pub mod cli_args;
pub mod options;
pub mod policy;
pub mod runner;
pub mod settings;
