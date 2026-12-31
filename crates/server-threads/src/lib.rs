//! Threads and turns in own mode: the thread commands tern sends and their effects, launches and
//! settlement (`threads`), and turns from a user's message to the settled run, with steering,
//! forks, rollback and recovery (`turns`). The two call each other throughout, so they share a
//! crate.

mod git;
pub mod threads;
pub mod turns;
mod unwind;

// What threads and turns name beside them, as they did under `own`.
use tern_server_assets as assets;
use tern_server_mcp as mcp;
use tern_server_projection::{composer_context, legacy, reads};
use tern_server_store::{db, settings};
use tern_server_vcs as vcs;

/// How long the tests wait for what must come. It only stops a test that hangs, so it is far more
/// than a slow computer needs.
#[cfg(test)]
const PATIENCE: std::time::Duration = std::time::Duration::from_secs(60);
