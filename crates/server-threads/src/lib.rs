#![warn(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Threads and turns in own mode: the thread commands tern sends and their effects, launches and
//! settlement (`threads`), and turns from a user's message to the settled run, with steering,
//! forks, rollback and recovery (`turns`). The two call each other throughout, so they share a
//! crate.

pub mod threads;
pub mod turns;

// What threads and turns name beside them, as they did under `own`.
use tern_server_assets as assets;
use tern_server_mcp as mcp;
use tern_server_projection::{composer_context, legacy, reads};
use tern_server_store::{db, settings};
use tern_server_vcs as vcs;
