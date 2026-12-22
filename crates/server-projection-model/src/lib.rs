//! The read model's decisions, apart from the database they are read from: a shell row turned
//! into the thread or project shell upstream sends and the items the shell stream sends for the
//! events it follows (`shell`), how thread search folds, tokenizes, grades, cuts and ranks a
//! message and scores a thread's title (`search`), a message's composer context as it is stored
//! and as the provider reads it (`composer_context`), the usage-limit recovery a thread arms and
//! the candidate its query reads (`limit_recovery`), a pull request link's key (`pull_requests`),
//! a thread's payload as a command changes it (`thread`), one turn item as `getTurnItem` sends
//! it, its long fields bounded (`turn_item`), a project's repository identity as git's and ssh's
//! output name it (`identity`), what project enrichment keeps of its lookups of it (`enrich`),
//! the events a V1 message becomes when its transcript is imported (`legacy`),
//! which turn items a timeline shows (`visibility`), a thread's projection as built from its
//! rows with the history a fork inherits and the windows it is read with (`projection`), how
//! its history splits into pages and the cursors that name them (`paging`), the recent window
//! a bounded snapshot keeps and the projection as the wire encodes it (`bounded`), the page the
//! history route answers before a cursor (`history`), what the agent tools' record reads
//! refuse, look up and page (`records`), what the wire leaves out of a thread's records
//! (`wire`) and keeps of a tool's output (`tool_output`), a thread's stored events as its
//! stream sends them (`thread_events`), what a thread's subscription reads, replays and fails
//! with (`thread_stream`), and the JavaScript semantics the reads lean on (`js`).
//!
//! Nothing here runs a task, opens a database or touches a file: `tern-server-projection` reads
//! the rows and events and hands them in, so these rules are tested without a server.

pub mod bounded;
pub mod composer_context;
pub mod enrich;
pub mod history;
pub mod identity;
pub mod js;
pub mod legacy;
pub mod limit_recovery;
pub mod paging;
pub mod projection;
pub mod pull_requests;
pub mod records;
pub mod search;
pub mod shell;
pub mod thread;
pub mod thread_events;
pub mod thread_stream;
pub mod tool_output;
pub mod turn_item;
pub mod visibility;
pub mod wire;

#[cfg(test)]
mod invariants;
