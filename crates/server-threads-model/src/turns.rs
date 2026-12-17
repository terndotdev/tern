//! Turn decisions: the domain event a run decides (`domain`), the child work it owns (`children`),
//! when a streaming message reaches storage (`stream`), what a model selection change plans
//! (`selection`), steering policy (`steer`), `thread.create` and `message.dispatch` decisions
//! (`intake`), and the shapes of commands and schemas (`commands`, `schemas`).

pub mod children;
pub mod commands;
pub mod domain;
pub mod intake;
pub mod schemas;
pub mod selection;
pub mod steer;
pub mod stream;
