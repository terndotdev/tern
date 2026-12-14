//! Terminals, GPUI-free.
//!
//! The crate root is the thread's interactive shells, which the server runs in the thread's
//! folder, as upstream's thread terminal drawer has them.
//!
//! The server owns each PTY and keeps it running while no client follows
//! it, so a terminal works the same on a remote server and comes back after
//! a reconnect from the history the server replays. This module keeps what
//! the client decides: which terminals a thread has, what keys send, how
//! many cells fit, how output is batched, and the emulated screen.

#![warn(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

pub mod batch;
pub mod emulator;
pub mod grid;
pub mod keys;
pub mod server;
pub mod sessions;
#[cfg(feature = "testing")]
pub mod testing;

pub use emulator::{Cursor, CursorShape, Emulator, Frame, Palette, SelectionKind, Span};
pub use grid::GridSize;
pub use sessions::{Label, Sessions, Tab, Toggled};
