//! Terminals, GPUI-free.
//!
//! The crate root is the thread's interactive shells, which the server runs in the thread's
//! folder, as upstream's thread terminal drawer has them.
//!
//! The server owns each PTY and keeps it running while no client follows
//! it, so a terminal works the same on a remote server and comes back after
//! a reconnect from the history the server replays. This module keeps what
//! the client decides: which terminals a thread has, what keys send, how
//! many cells fit, how output is batched, the emulated screen, and the
//! terminal views' text (`text`).

pub mod batch;
#[cfg(not(target_family = "wasm"))]
pub mod emulator;
pub mod grid;
pub mod keys;
#[cfg(not(target_family = "wasm"))]
pub mod server;
pub mod sessions;
#[cfg(feature = "testing")]
pub mod testing;
pub mod text;

#[cfg(not(target_family = "wasm"))]
pub use emulator::{Cursor, CursorShape, Emulator, Frame, Palette, SelectionKind, Span};
pub use grid::GridSize;
pub use sessions::{Label, Sessions, Tab, Toggled};
