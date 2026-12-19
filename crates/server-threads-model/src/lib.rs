//! Turns' decisions, apart from the processes, store and bridge they act on: the child work a run
//! owns and ends with it (`turns::children`), when a streaming message reaches storage
//! (`turns::stream`), what a message checks and records on its way to a run (`turns::admit`),
//! what a message that starts a run at once writes (`turns::begin`), what starting a run's turn
//! decides (`turns::start`), what a context handoff carries and which a run delivers
//! (`turns::handoff`), what recovery decides of a thread's records after a restart or shutdown,
//! with the cut work it notes and the events its reconcile builds (`turns::recovery`,
//! `turns::recovery::reconcile`, `turns::restart_note`), how provider-native subagents end when
//! nothing will report on them (`turns::subagents`), what an adapter event becomes from the rows
//! read for it (`turns::ingest`), what a run decides while its events are ingested and when it
//! settles (`turns::run`), what letting go of a provider session decides (`turns::sessions`),
//! what rewinding a thread to a checkpoint decides (`turns::rollback`), where a fresh context
//! starts and what a provider switch hands over (`turns::boundary`, `turns::switch`), what
//! `thread.fork` decides and what a fork's first run hands over (`turns::fork`), what a side
//! chat's first message hands over (`turns::side_chat`), and what a title generation reads and
//! its completion writes (`threads::titles`).
//!
//! They build on the thread commands' decisions, from what a command decides (`threads::plan`)
//! to what a delegated task's progress, result and delivery decide (`threads::delegation`), which
//! are `tern-server-thread-plan-model`'s and `tern-server-thread-commands-model`'s, re-exported
//! here where they were through `tern-server-thread-commands-model`, so `tern-server-threads`
//! reads every decision through this crate.
//!
//! Nothing here runs a task, opens a database or touches a file: `tern-server-threads` reads the
//! state, hands it in and carries out what comes back, so these rules are tested without a
//! server.

pub mod threads;
pub mod turns;

#[cfg(test)]
mod invariants;
