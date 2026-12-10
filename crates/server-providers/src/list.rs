//! The provider list's rules: how a new snapshot replaces a row ([`merge`]) and the status each
//! instance last showed, saved for the next start ([`cache`]).

pub mod cache;
pub mod merge;
