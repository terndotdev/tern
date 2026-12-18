//! Turn decisions: the domain event a run decides (`domain`), the child work it owns (`children`),
//! when a streaming message reaches storage (`stream`), what a model selection change plans
//! (`selection`), steering policy (`steer`), `thread.create` and `message.dispatch` decisions
//! (`intake`), what a message checks and records on its way to a run (`admit`), what a message
//! that starts a run at once writes (`begin`), what starting a run's turn decides (`start`), what
//! a context handoff carries and which a run delivers (`handoff`), what `thread.fork` decides and
//! what a fork's first run hands over (`fork`), what a side chat's first message hands over
//! (`side_chat`), what recovery decides after a restart or shutdown
//! and the events its reconcile builds (`recovery`), how provider-native subagents end when
//! nothing will report on them and what a single subagent's Stop requires (`subagents`), the background work a restart cut and the
//! note it leaves (`restart_note`), what rewinding a thread to a checkpoint decides (`rollback`),
//! where a fresh context starts and which provider thread a message goes back to (`boundary`),
//! what a provider switch hands over (`switch`), and the shapes of commands and schemas
//! (`commands`, `schemas`).

pub mod admit;
pub mod begin;
pub mod boundary;
pub mod children;
pub mod commands;
pub mod domain;
pub mod fork;
pub mod handoff;
pub mod intake;
pub mod recovery;
pub mod restart_note;
pub mod rollback;
pub mod schemas;
pub mod selection;
pub mod side_chat;
pub mod start;
pub mod steer;
pub mod stream;
pub mod subagents;
pub mod switch;
