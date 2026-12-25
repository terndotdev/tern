//! The servers feature's logic: the servers tern follows, pairing with one,
//! the server tern runs on this Mac (`tern-server`) and the Node it runs the
//! agents with, a server's folders, the project changes the UI sends, the
//! servers and tokens kept between launches, and having the server take in a
//! backup file before tern reads its own. It knows nothing about the UI, so
//! it runs in tests without GPUI.

pub mod folders;
pub mod front;
pub mod local_server;
pub mod node;
pub mod pairing;
pub mod project;
pub mod saved;
pub mod servers;
pub mod take_in;
