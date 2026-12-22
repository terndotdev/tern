//! Thread commands' decisions, apart from the processes, store and bridge they act on: what
//! stopping and interrupting a thread's work decides (`threads::stop`), what answering a runtime
//! request decides (`threads::respond`), which threads settle on their own and when
//! (`threads::settlement`), whether a usage-limited thread is armed or resumed
//! (`threads::limit_recovery`), what a delegated task's request, progress, result and delivery
//! decide (`threads::delegation`), what a thread launch and its workspace preparation decide of
//! what they read (`threads::launch`, `threads::workspace`), what the thread tools agents call
//! decide of what they read (`threads::agents`), whether an agent may change a thread
//! (`threads::metadata`), what its new threads, issue links and pull request links decide
//! (`threads::batch_creation`, `threads::issues`, `threads::pull_requests`), and what dispatching a
//! command decides around it: its receipt's answer, its error and what follows it
//! (`threads::dispatch`).
//!
//! What these build on, from what a command decides (`threads::plan`) and what each thread
//! command does from the state read for it (`threads::decide`) to the queue, the pull request
//! watches and `thread.create` and a dispatch (`turns::intake`), is
//! `tern-server-thread-plan-model`'s, re-exported here where it was, so
//! `tern-server-threads-model` reads every module by the same paths. Nothing here runs a task,
//! opens a database or touches a file: `tern-server-threads` reads the state, hands it in and
//! carries out what comes back, so these rules are tested without a server.

pub mod threads;
pub mod turns;

#[cfg(test)]
mod invariants;
