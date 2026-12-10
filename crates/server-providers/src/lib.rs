//! The provider registry in Rust (`docs/bridge-to-rust.md`, step 18o): each provider instance's
//! status, models and usage limits on their refresh schedule, ported from upstream's
//! `ProviderRegistry`, `ProviderInstanceRegistry` and `makeManagedServerProvider`.
//!
//! This first part holds the rules the registry follows:
//!
//! - [`usage_limits`]: usage limits as upstream builds and merges them.
//! - [`list`]: how a snapshot replaces its row, and the status cache.
//! - [`order`]: the order names and providers are listed in.
//!
//! Nothing uses the crate until step 18o's switch: `tern-server` still answers from the
//! provider bridge.

pub mod list;
pub mod order;
pub mod usage_limits;
