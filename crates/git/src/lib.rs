//! Git, GPUI-free: where a new thread works and on which branch, what a
//! thread's runs changed, Git patches, committing, pushing and opening a pull
//! request, a thread's pull request, the stashes of its folder, and the local
//! `git` CLI that runs the stash commands.

#![warn(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

pub mod branches;
pub mod changes;
pub mod cli;
pub mod diff;
pub mod git_actions;
pub mod pull_request;
pub mod stash;
#[cfg(any(test, feature = "testing"))]
pub mod testing;
