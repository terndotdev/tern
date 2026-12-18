//! The read model's decisions, apart from the database they are read from: a shell row turned
//! into the thread shell upstream sends and the items the shell stream sends for the events it
//! follows (`shell`), how thread search folds, tokenizes, grades and cuts a message (`search`),
//! a message's composer context as it is stored and as the provider reads it
//! (`composer_context`), the usage-limit recovery a thread arms and the candidate its query reads
//! (`limit_recovery`), a pull request link's key (`pull_requests`), a thread's payload as a
//! command changes it (`thread`), one turn item as `getTurnItem` sends it, its long fields
//! bounded (`turn_item`), and a project's repository identity as git's and ssh's output name it
//! (`identity`).
//!
//! Nothing here runs a task, opens a database or touches a file: `tern-server-projection` reads
//! the rows and events and hands them in, so these rules are tested without a server.

pub mod composer_context;
pub mod identity;
pub mod limit_recovery;
pub mod pull_requests;
pub mod search;
pub mod shell;
pub mod thread;
pub mod turn_item;

#[cfg(test)]
mod invariants;
