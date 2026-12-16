//! The servers views: the connect form and what it says about the server on
//! this Mac, `tern-server`, which tern runs as that server, the folder browser
//! that adds a project from a server's folders, and the window's presence the
//! backends report to their servers.

#![warn(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

pub mod connect;
pub mod folder_browser;
pub mod front;
pub mod host;
pub mod local;
pub mod prefs;
pub mod presence;
pub mod text;
