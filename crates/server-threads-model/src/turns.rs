//! Turn decisions: what a message checks and records on its way to a run (`admit`), what a
//! message that starts a run at once writes (`begin`), what starting a run's turn decides
//! (`start`), what a context handoff carries and which a run delivers (`handoff`), what
//! `thread.fork` decides and what a fork's first run hands over (`fork`), what a side chat's
//! first message hands over (`side_chat`), where a fresh context starts and which provider thread
//! a message goes back to (`boundary`), what a provider switch hands over and when it is one
//! between accounts (`switch`), and what starting the next queued run decides (`queue`). What the
//! effects that reach a turn under way decide is in `control`.
//!
//! The child work a run owns (`children`), when a streaming message reaches storage (`stream`),
//! what recovery decides after a restart or shutdown and the events its reconcile builds
//! (`recovery`), how provider-native subagents end when nothing will report on them and what a
//! single subagent's Stop requires (`subagents`), what an adapter event becomes from the rows
//! read for it (`ingest`), what a run decides while its session's events are ingested and when it
//! settles (`run`), what a session reports outside any run (`session_events`), what letting go of
//! a provider session decides (`sessions`), the background work a restart cut and the note it
//! leaves (`restart_note`), whether and how a run a restart cut short is continued
//! (`continuation`) and what rewinding a thread to a checkpoint decides (`rollback`) are
//! `tern-server-thread-runs-model`'s, re-exported here where they were. The domain event
//! (`domain`), a model selection change's plan (`selection`), which driver runs a provider
//! instance (`routing`), steering policy (`steer`), `thread.create` and `message.dispatch`
//! decisions (`intake`) and the shapes of commands and schemas (`commands`, `schemas`) are
//! `tern-server-thread-plan-model`'s, re-exported here where they were through
//! `tern-server-thread-commands-model`.

pub use tern_server_thread_commands_model::turns::{
    commands, domain, intake, routing, schemas, selection, steer,
};
pub use tern_server_thread_runs_model::turns::{
    children, continuation, ingest, recovery, restart_note, rollback, run, session_events,
    sessions, stream, subagents,
};

pub mod admit;
pub mod begin;
pub mod boundary;
pub mod control;
pub mod fork;
pub mod handoff;
pub mod queue;
pub mod side_chat;
pub mod start;
pub mod switch;
