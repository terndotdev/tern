//! Connection to a tern or upstream server.
//!
//! Ported from the parts of `upstream/packages/client-runtime` tern needs. The
//! crate knows nothing about the UI, so it runs in tests without GPUI.

pub mod activity;
pub mod address;
mod asked;
mod check_error;
#[cfg(not(target_family = "wasm"))]
pub mod cli;
pub mod command;
#[cfg(not(target_family = "wasm"))]
mod connection;
pub mod dirs;
pub mod file_picker;
pub mod label_text;
mod memo;
pub mod menus;
pub mod outgoing;
pub mod panel;
pub mod paths;
mod rpc_error;
pub mod server_events;
pub mod shell;
#[cfg(any(debug_assertions, feature = "testing"))]
pub mod testing;
pub mod text_find;
pub mod timestamps;
pub mod tone;
#[cfg(not(target_family = "wasm"))]
pub mod transport;
mod unique;
pub mod usage_pace;

pub use asked::{Answer, Asked, Job, Ticket};
pub use check_error::CheckError;
#[cfg(not(target_family = "wasm"))]
pub use connection::{ConnectError, Connection, Endpoint, Subscription};
pub use memo::{Inputs, Kept, Memo, Shared};
pub use rpc_error::RpcError;
pub use shell::{
    Shell, ThreadActivity, has_unseen_completion, is_settled, is_usage_limited, matches_query,
    waits_on_background_work,
};
/// The clock that never goes back. In a browser the standard library has none and
/// panics, so what decides by a time takes this one.
#[cfg(not(target_family = "wasm"))]
pub use std::time::Instant;
pub use unique::Unique;
#[cfg(target_family = "wasm")]
pub use web_time::Instant;

/// How long the tests wait for what must come. It only stops a test that hangs, so it is far more
/// than a slow computer needs.
#[cfg(test)]
const PATIENCE: std::time::Duration = std::time::Duration::from_secs(60);
