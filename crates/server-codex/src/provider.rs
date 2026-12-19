//! What the provider registry reads of Codex (step 18o of `docs/bridge-to-rust.md`), ported from
//! upstream's `CodexDriver`, `CodexProvider` and `CodexManagedProvider`, as plain functions the
//! registry's Codex driver (`tern-server-providers`) puts together:
//!
//! - [`settings`]: an instance's config and the homes it names; [`home`] makes a shadow home.
//! - [`launch`]: how a Codex process starts, and an existing instance's launch.
//! - [`probe`]: a status check's app-server and what it reads; [`helper`]: the warm app-server
//!   the reads between checks share.
//! - [`status`]: the row a check publishes; [`models`]: the models it lists; [`usage`]: the
//!   login's usage limits and whether its quota is in play.
//! - Managed instances: [`install`] picks the Codex they run, [`chatgpt`] keeps their ChatGPT
//!   connection, and [`managed`] prepares their processes with tern's token broker.
//!   [`oauth`] signs in to ChatGPT.

pub mod chatgpt;
pub mod helper;
pub mod home;
pub mod install;
pub mod launch;
pub mod managed;
pub mod models;
pub mod oauth;
pub mod probe;
pub mod settings;
pub mod shadow;
pub mod status;
pub mod usage;
