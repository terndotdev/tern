//! The workspace's Pull Requests and Issues pages, as upstream's
//! `PullRequestsPage` and `IssuesPage`: what the search field asks for
//! (`query`), which project a page opens on (`opening`), what each page
//! reads and how it orders and groups it (`pulls`, `issues`), how a read
//! lands (`read`), and the threads working on a pull request or an issue
//! (`links`) with the agent state a row shows for them (`agent`). It knows
//! nothing about the UI.

pub mod agent;
pub mod issues;
pub mod links;
pub mod opening;
pub mod pulls;
pub mod query;
pub mod read;
#[cfg(any(test, feature = "testing", debug_assertions))]
pub mod testing;
