//! The provider registry in Rust (`docs/bridge-to-rust.md`, step 18o): each provider instance's
//! status, models and usage limits on their refresh schedule, ported from upstream's
//! `ProviderRegistry`, `ProviderInstanceRegistry` and `makeManagedServerProvider`.
//!
//! - [`auth`]: signing in to an instance, one change at a time.
//! - [`install`]: the managed runtimes tern installs for a driver.
//! - [`registry`]: the instances the settings ask for and the list of their snapshots.
//! - [`snapshot`]: one instance's snapshot, its checks and usage limits on their schedule.
//! - [`driver`]: what the registry needs of a driver, and what it gives one.
//! - [`drivers`]: the drivers themselves.
//! - [`manifest`]: the models each driver offers and the provider versions that work.
//! - [`list`]: how a snapshot replaces its row, and the status cache.
//! - [`usage_limits`]: usage limits as upstream builds and merges them.
//! - [`background`]: when background checks run, from the clients' activity leases.
//! - [`instances`]: which instances the settings ask for.
//! - [`order`]: the order names and providers are listed in.
//! - [`text_generation`]: which instance writes a text, and what runs it.
//!
//! `tern-server` runs it in own mode (`own/providers.rs`); the provider bridge keeps no registry.

#![warn(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

pub mod auth;
pub mod background;
pub mod driver;
pub mod drivers;
pub mod install;
pub mod instances;
pub mod list;
pub mod manifest;
pub mod order;
pub mod registry;
pub mod snapshot;
#[cfg(any(test, feature = "testing"))]
pub mod testing;
pub mod text_generation;
pub mod usage_limits;

pub use driver::{CreateInput, Driver, Host, Instance, Metadata};
pub use registry::Registry;
pub use snapshot::{Check, ManagedSnapshot, UsageProbe};
