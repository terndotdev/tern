//! The workspace's Pull Requests and Issues pages, which show in place of
//! the conversation: the search and menus over each list, its rows, and the
//! detail of the row picked beside it (`pulls_page`, `issues_page`), the menu
//! of a link in it (`link_menu`), and the setting of the project they open on
//! (`settings`). The app opens them, gives them what they show of the window
//! ([`content::Content`]) and binds Esc to [`ClosePage`] in their key context, [`CONTEXT`].

mod common;
pub mod content;
mod github_state;
mod glyph;
mod issue_detail;
pub mod issues_page;
pub mod link_menu;
mod pull_detail;
pub mod pulls_page;
pub mod settings;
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
