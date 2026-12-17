//! Turn decisions: the domain event a run decides (`domain`), the child work it owns (`children`),
//! when a streaming message reaches storage (`stream`), what a model selection change plans
//! (`selection`), and the shapes of commands and schemas (`commands`, `schemas`).

pub mod children;
pub mod commands;
pub mod domain;
pub mod schemas;
pub mod selection;
pub mod stream;
