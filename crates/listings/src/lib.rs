//! The workspace's Pull Requests and Issues pages, as upstream's
//! `PullRequestsPage` and `IssuesPage`: what the search field asks for
//! (`query`), what each page reads and how it orders and groups it (`pulls`,
//! `issues`), how a read lands (`read`), and the threads working on a pull
//! request or an issue (`links`). It knows nothing about the UI.

#![warn(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

pub mod issues;
pub mod links;
pub mod pulls;
pub mod query;
pub mod read;
#[cfg(any(test, feature = "testing", debug_assertions))]
pub mod testing;
