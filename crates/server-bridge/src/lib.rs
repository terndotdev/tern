//! JSON-RPC 2.0 over a child process's stdin and stdout, one message per line, with requests in
//! both directions: the codec ([`codec`]), the peer that matches answers to requests and cancels
//! the ones dropped ([`peer`]), and the handling of a Node program that speaks it ([`process`]):
//! started when first needed, checked by its protocol version in `initialize`, and reported when
//! it exits so lost sessions can be recovered. The Claude agent SDK's pipe runs on all three, and
//! Codex's app-server client and the ACP client on the codec and the peer.
//!
//! The crate keeps the name of the provider bridge it was written for (`bridge/`).

pub mod codec;
pub mod peer;
pub mod process;

pub use codec::RpcError;
pub use peer::{CallError, Handler, NoRequests, Notification, Peer};
pub use process::{Bridge, BridgeError, Client, Command, Event, Options, StartError};

/// Time since `started` in milliseconds, to a tenth, for logs.
fn millis(started: tokio::time::Instant) -> String {
    format!("{:.1}", started.elapsed().as_secs_f64() * 1000.0)
}

/// How long the tests wait for what must come. It only stops a test that hangs, so it is far more
/// than a slow computer needs.
#[cfg(test)]
const PATIENCE: std::time::Duration = std::time::Duration::from_secs(60);
