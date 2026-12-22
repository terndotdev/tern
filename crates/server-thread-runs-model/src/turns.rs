//! Decisions of a run under way and after it: the child work a run owns (`children`), how
//! provider-native subagents end when nothing will report on them and what a single subagent's
//! Stop requires (`subagents`), what an adapter event becomes from the rows read for it
//! (`ingest`), what a run decides while its session's events are ingested and when it settles
//! (`run`), what a session reports outside any run (`session_events`), what letting go of a
//! provider session decides (`sessions`), when a streaming message reaches storage (`stream`),
//! what recovery decides after a restart or shutdown and the events its reconcile builds
//! (`recovery`), the background work a restart cut and the note it leaves (`restart_note`), whether
//! and how a run a restart cut short is continued (`continuation`), and what rewinding a thread
//! to a checkpoint decides (`rollback`). The domain event (`domain`), a model selection change's
//! plan (`selection`) and the shapes of schemas (`schemas`) are `tern-server-thread-plan-model`'s,
//! re-exported here where they were through `tern-server-thread-commands-model`.

pub use tern_server_thread_commands_model::turns::{domain, schemas, selection};

pub mod children;
pub mod continuation;
pub mod ingest;
pub mod recovery;
pub mod restart_note;
pub mod rollback;
pub mod run;
pub mod session_events;
pub mod sessions;
pub mod stream;
pub mod subagents;
