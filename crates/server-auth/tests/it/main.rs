//! The crate's integration tests, in one binary so a change links them once. A new file here
//! is a module below.

#![warn(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod auth;
mod fixture;
mod issuance;
