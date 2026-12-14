//! The servers feature's logic: the servers tern follows, pairing with one,
//! the server tern runs on this Mac (`tern-server`) and the Node it runs the
//! agents with, a server's folders, the project changes the UI sends, and
//! the servers and tokens kept between launches. It knows nothing about the UI, so it runs in tests without GPUI.

#![warn(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

pub mod folders;
pub mod front;
pub mod local_server;
pub mod node;
pub mod pairing;
pub mod project;
pub mod saved;
pub mod servers;
