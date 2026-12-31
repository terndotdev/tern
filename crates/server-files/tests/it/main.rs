//! The crate's integration tests, in one binary so a change links them once. A new file here
//! is a module below.
//!
//! They replay frames recorded from upstream on a Unix server.

mod host;
// Not on Windows: the recorded answers write paths and links to files as Unix does.
#[cfg(unix)]
mod reads;
mod refs;
mod support;
