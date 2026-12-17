//! The crate's integration tests, in one binary so a change links them once. A new file here
//! is a module below.

#![warn(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod fixture_db;
mod identity;
mod search;
mod shell;
mod turn_item;
