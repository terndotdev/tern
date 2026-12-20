//! The crate's integration tests, in one binary so a change links them once. A new file here
//! is a module below.
//!
//! They replay frames recorded from upstream on a Unix server, with POSIX paths and links in
//! the seeded tree, so they run on Unix only; the crate's unit tests run on Windows too.

#[cfg(unix)]
mod reads;
#[cfg(unix)]
mod refs;
#[cfg(unix)]
mod support;
