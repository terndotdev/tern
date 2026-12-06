//! The adapter seam (`docs/bridge-to-rust.md`, step 18a): what every provider adapter, Rust or
//! Node, sits behind.
//!
//! - [`ids`]: the id allocator (`IdAllocator.ts`), so every adapter names its rows as upstream's
//!   does.

pub mod ids;
