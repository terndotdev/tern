//! The thread command decisions the others build on, apart from the processes, store and bridge
//! they act on: what a thread command decides, the events and effects to commit or why it is
//! refused (`threads::plan`), what each thread command does from the state read for it, with the
//! records it reads (`threads::decide`, `threads::work`), what the queue commands decide
//! (`threads::control`), what the pull request watch and link commands decide and which queued
//! wakes stay current (`threads::watches`), how a linked pull request's snapshot follows
//! its host and what the pull request sync and watches decide of the links they read
//! (`threads::pull_request_snapshot`, `threads::pull_request_sync`,
//! `threads::pull_request_watch`), the palette visit a thread open records (`threads::opens`), the domain event a run decides
//! (`turns::domain`), what `thread.create` and a dispatch's queue and steering decide
//! (`turns::intake`, `turns::steer`), what a steer into a running turn writes and what promoting
//! a queued message to steer checks (`turns::steer`), what a model selection change plans
//! (`turns::selection`), which driver runs a provider instance (`turns::routing`), and the shapes of commands and of the schemas events are written in
//! (`turns::commands`, `turns::schemas`).
//!
//! Split from `tern-server-thread-commands-model`, which re-exports each module where it was and
//! holds the thread commands built on these. Nothing here runs a task, opens a database or
//! touches a file: `tern-server-threads` reads the state, hands it in and carries out what comes
//! back, so these rules are tested without a server.

pub mod threads;
pub mod turns;

#[cfg(test)]
mod invariants;
