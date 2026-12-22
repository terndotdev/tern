//! Turns' decisions, apart from the processes, store and bridge they act on: what a message
//! checks and records on its way to a run (`turns::admit`), what a message that starts a run at
//! once writes (`turns::begin`), what starting a run's turn decides (`turns::start`), what a
//! context handoff carries and which a run delivers (`turns::handoff`), where a fresh context
//! starts and what a provider switch hands over (`turns::boundary`, `turns::switch`), what
//! `thread.fork` decides and what a fork's first run hands over (`turns::fork`), what a side
//! chat's first message hands over (`turns::side_chat`), what starting the next queued run decides
//! (`turns::queue`), what a steer, an answer and an interrupt reach of a turn under way
//! (`turns::control`), and what a title generation reads and its completion writes
//! (`threads::titles`).
//!
//! The decisions of a run under way and after it, from the child work a run owns
//! (`turns::children`) to what recovery decides after a restart or shutdown (`turns::recovery`)
//! and what rewinding a thread to a checkpoint decides (`turns::rollback`), are
//! `tern-server-thread-runs-model`'s. The thread commands' decisions, from what a command decides
//! (`threads::plan`) to what a delegated task's progress, result and delivery decide
//! (`threads::delegation`), are `tern-server-thread-plan-model`'s and
//! `tern-server-thread-commands-model`'s, through `tern-server-thread-commands-model`. Both are
//! re-exported here where they were, so `tern-server-threads` reads every decision through this
//! crate.
//!
//! Nothing here runs a task, opens a database or touches a file: `tern-server-threads` reads the
//! state, hands it in and carries out what comes back, so these rules are tested without a
//! server.

pub mod threads;
pub mod turns;

#[cfg(test)]
mod invariants;
