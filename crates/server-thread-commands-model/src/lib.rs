//! Thread commands' decisions, apart from the processes, store and bridge they act on: what a
//! thread command decides, the events and effects to commit or why it is refused
//! (`threads::plan`), what each thread command does from the state read for it, with the records
//! it reads (`threads::decide`, `threads::work`), what the queue commands decide
//! (`threads::control`), what stopping and interrupting a thread's work decides
//! (`threads::stop`), what answering a runtime request decides (`threads::respond`), which
//! threads settle on their own and when (`threads::settlement`), whether a usage-limited thread
//! is armed or resumed (`threads::limit_recovery`), what the pull request watch and link commands
//! decide and which queued wakes stay current (`threads::watches`), what the pull request sync
//! and watches decide of the links they read (`threads::pull_request_sync`,
//! `threads::pull_request_watch`), what a delegated task's progress, result and delivery decide
//! (`threads::delegation`), what a thread launch and its workspace preparation decide of what
//! they read (`threads::launch`, `threads::workspace`), what the thread tools agents call decide
//! of what they read (`threads::agents`), the palette visit a thread open records
//! (`threads::opens`), the domain event a run decides (`turns::domain`), what `thread.create` and
//! a dispatch's queue and steering decide (`turns::intake`, `turns::steer`), what a model
//! selection change plans (`turns::selection`), and the shapes of commands and of the schemas
//! events are written in (`turns::commands`, `turns::schemas`).
//!
//! Split from `tern-server-threads-model`, which re-exports each module where it was and holds
//! the turns' decisions above these. Nothing here runs a task, opens a database or touches a
//! file: `tern-server-threads` reads the state, hands it in and carries out what comes back, so
//! these rules are tested without a server.

pub mod threads;
pub mod turns;

#[cfg(test)]
mod invariants;
