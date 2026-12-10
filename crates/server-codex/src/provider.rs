//! What the provider registry reads of Codex (step 18o of `docs/bridge-to-rust.md`), ported from
//! upstream's `CodexDriver`, `CodexProvider` and `CodexManagedProvider`, as plain functions the
//! registry's Codex driver (`tern-server-providers`) puts together:
//!
//! - [`settings`]: an instance's config and the homes it names; [`home`] makes a shadow home.
//! - [`launch`]: how a Codex process starts, and an existing instance's launch.
//! - [`models`]: the models a row lists; [`usage`]: the login's usage limits and whether its
//!   quota is in play.

pub mod home;
pub mod launch;
pub mod models;
pub mod settings;
pub mod usage;
