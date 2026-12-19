//! The thread command decisions a run's decisions build on: what a command decides (`plan`) and
//! what each thread command does from the state read for it (`decide`), which are
//! `tern-server-thread-plan-model`'s, and what stopping a thread's work decides (`stop`), which is
//! `tern-server-thread-commands-model`'s. They are re-exported here, through
//! `tern-server-thread-commands-model`, where the turn modules read them.

pub use tern_server_thread_commands_model::threads::{decide, plan, stop};
