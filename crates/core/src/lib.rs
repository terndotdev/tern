//! Connection to a tern or upstream server.
//!
//! Ported from the parts of `upstream/packages/client-runtime` tern needs. The
//! crate knows nothing about the UI, so it runs in tests without GPUI.

#![warn(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

pub mod activity;
pub mod cli;
pub mod command;
mod connection;
pub mod file_picker;
pub mod label_text;
pub mod menus;
pub mod outgoing;
pub mod panel;
pub mod shell;
#[cfg(any(debug_assertions, feature = "testing"))]
pub mod testing;
pub mod text_find;
pub mod timestamps;
pub mod tone;

pub use connection::{ConnectError, Connection, Endpoint, RpcError, Subscription};
pub use shell::{
    Shell, ThreadActivity, has_unseen_completion, is_settled, is_usage_limited, matches_query,
};
