//! The workflows tern comes with, each in a module of its own.
//!
//! A run keeps the version of the template it started with and builds its plan again whenever it
//! goes on, so the plan of a version that shipped never changes: a change to its steps, to what
//! they read or to where they lead is a new version, beside the one its runs still follow.

pub mod second_opinion;

use super::engine::Template;

/// Every version of every template, in the order clients list them.
pub fn builtin() -> Vec<Template> {
    vec![second_opinion::template()]
}
