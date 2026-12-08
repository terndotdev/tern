//! The runtime model of an ACP session, ported from upstream's
//! `packages/provider-acp/src/server/runtimeModel.ts`: what the adapter makes of the agent's
//! notifications and requests. ACP objects stay `serde_json::Value`s as sent (after the compat
//! decode), so what is persisted matches upstream byte for byte.
//!
//! - [`js`]: strings and JSON values read as JavaScript reads them.

pub mod js;
