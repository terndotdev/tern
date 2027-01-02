//! The servers feature's logic: the servers tern follows, pairing with one,
//! the server tern runs on this Mac (`tern-server`), the Node it runs the
//! agents with and when its lack holds tern to its start screen
//! (`node_lock`), a server's folders, the project changes the UI sends, the
//! servers and tokens kept between launches, having the server take in a
//! backup file before tern reads its own, and the servers' text (`text`). It
//! knows nothing about the UI, so it runs in tests without GPUI.

pub mod folders;
pub mod form;
#[cfg(not(target_family = "wasm"))]
pub mod front;
pub mod local_server;
pub mod no_node;
#[cfg(not(target_family = "wasm"))]
pub mod node;
#[cfg(not(target_family = "wasm"))]
pub mod node_lock;
#[cfg(not(target_family = "wasm"))]
pub mod pairing;
pub mod pairing_link;
pub mod project;
#[cfg(not(target_family = "wasm"))]
pub mod saved;
pub mod servers;
#[cfg(not(target_family = "wasm"))]
pub mod take_in;
pub mod text;
