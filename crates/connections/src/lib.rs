//! The servers feature's logic: the servers tern follows, pairing with one,
//! the server tern runs on this Mac (`tern-server`), the Node it runs the
//! agents with and when its lack holds tern to its start screen
//! (`node_lock`), a server's folders, the project changes the UI sends, the
//! servers and tokens kept between launches, and having the server take in a
//! backup file before tern reads its own. It knows nothing about the UI, so
//! it runs in tests without GPUI.

pub mod folders;
pub mod form;
pub mod front;
pub mod local_server;
pub mod node;
pub mod node_lock;
pub mod pairing;
pub mod project;
pub mod saved;
pub mod servers;
pub mod take_in;
