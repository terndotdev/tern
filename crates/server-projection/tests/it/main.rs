//! The crate's integration tests, in one binary so a change links them once. A new file here
//! is a module below.

mod fixture_db;
// Replays upstream's identities with a shell-script ssh and links, on Unix.
#[cfg(unix)]
mod identity;
mod memory;
mod search;
mod shell;
mod turn_item;
