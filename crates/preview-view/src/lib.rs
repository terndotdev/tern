//! The browser preview tab: a web page in the panel beside the
//! conversation, with its address bar, find bar and the local servers it
//! offers, over the platform's web view (`host`).

#![warn(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

pub mod frame;
pub mod host;
pub mod panel;
pub mod render;
pub mod text;
