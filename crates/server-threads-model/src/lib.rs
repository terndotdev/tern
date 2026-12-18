//! Threads' and turns' decisions, apart from the processes, store and bridge they act on: what a
//! thread command decides, the events and effects to commit or why it is refused
//! (`threads::plan`), the domain event a run decides (`turns::domain`), the child work a run owns and ends with it
//! (`turns::children`), when a streaming message reaches storage (`turns::stream`), the shapes
//! of commands and of the schemas events are written in (`turns::commands`, `turns::schemas`),
//! what the queue commands decide (`threads::control`), what starting a run's turn decides
//! (`turns::start`), what a context handoff carries and which a run delivers (`turns::handoff`),
//! what recovery decides of a thread's records after a restart or shutdown, with the cut work
//! it notes and the events its reconcile builds (`turns::recovery`, `turns::recovery::reconcile`,
//! `turns::restart_note`), how provider-native subagents end when nothing will report on them
//! (`turns::subagents`), what rewinding a thread to a checkpoint decides (`turns::rollback`),
//! where a fresh context starts and what a provider switch hands over (`turns::boundary`,
//! `turns::switch`), what `thread.fork` decides and what a fork's first run hands over
//! (`turns::fork`), what a side chat's first message hands over (`turns::side_chat`), which
//! threads settle on their own and when (`threads::settlement`), whether a usage-limited thread
//! is armed or resumed (`threads::limit_recovery`), what the pull request watch and link commands
//! decide and which queued wakes stay current (`threads::watches`), what the pull request sync
//! and watches decide of the links they read (`threads::pull_request_sync`,
//! `threads::pull_request_watch`), what a title generation reads and its completion writes
//! (`threads::titles`), what a delegated task's progress, result and delivery decide
//! (`threads::delegation`), and the palette visit a thread open records
//! (`threads::opens`).
//!
//! Nothing here runs a task, opens a database or touches a file: `tern-server-threads` reads the
//! state, hands it in and carries out what comes back, so these rules are tested without a
//! server.

pub mod threads;
pub mod turns;

#[cfg(test)]
mod invariants;
