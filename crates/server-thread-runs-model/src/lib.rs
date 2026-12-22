//! The decisions of a run under way and after it, apart from the processes, store and bridge they
//! act on: the child work a run owns and ends with it (`turns::children`), how provider-native
//! subagents end when nothing will report on them (`turns::subagents`), what an adapter event
//! becomes from the rows read for it (`turns::ingest`), what a run decides while its events are
//! ingested and when it settles (`turns::run`), what letting go of a provider session decides
//! (`turns::sessions`), which events a session reports outside any run
//! (`turns::session_events`), when a streaming message reaches storage (`turns::stream`), what
//! recovery decides of a thread's records after a restart or shutdown, with the cut work it notes and the
//! events its reconcile builds (`turns::recovery`, `turns::recovery::reconcile`,
//! `turns::restart_note`), whether and how a run a restart cut short is continued and when a
//! continuation that failed to start starts again (`turns::continuation`), and what rewinding a
//! thread to a checkpoint decides (`turns::rollback`).
//!
//! They build on the thread commands' decisions (`threads::plan`, `threads::decide`,
//! `threads::stop`) and the turn shapes those hold (`turns::domain`, `turns::schemas`,
//! `turns::selection`), which are `tern-server-thread-plan-model`'s and
//! `tern-server-thread-commands-model`'s, re-exported here through
//! `tern-server-thread-commands-model` where the moved modules read them.
//!
//! Split from `tern-server-threads-model`, which re-exports each module where it was and holds
//! the decisions of a turn's start built on these. Nothing here runs a task, opens a database or
//! touches a file: `tern-server-threads` reads the state, hands it in and carries out what comes
//! back, so these rules are tested without a server.

pub mod threads;
pub mod turns;

#[cfg(test)]
mod invariants;
