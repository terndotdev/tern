//! The Git views: the Changes tab, with what a thread's runs changed or a
//! stash holds, the thread's pull request, the dialogs of the Git actions
//! and the stashes, and checking a pull request out for a new thread.

#![warn(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

pub mod changes_panel;
pub mod checkout;
pub mod git_actions;
pub mod pull_request_panel;
pub mod stash;
pub mod text;

gpui_kit::actions!(
    tern,
    [
        /// Copies the number of the thread's pull request.
        CopyPullRequestNumber,
    ]
);
