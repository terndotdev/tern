//! The workspace's Pull Requests and Issues pages, which show in place of
//! the conversation: the search and menus over each list, its rows, and the
//! detail of the row picked beside it (`pulls_page`, `issues_page`). The app
//! opens them, puts its functions in [`host::Host`] and binds Esc to
//! [`ClosePage`] in their key context, [`CONTEXT`].

#![warn(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;
mod glyph;
pub mod host;
mod issue_detail;
pub mod issues_page;
mod pull_detail;
pub mod pulls_page;
pub mod text;

/// The pages' key context, where Esc goes back to the threads.
pub const CONTEXT: &str = "ListingsPage";

gpui_kit::actions!(
    listings,
    [
        /// Leaves a page for the threads.
        ClosePage
    ]
);
