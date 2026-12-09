//! The provider bridge: a Node process that hosts upstream's provider
//! adapters unchanged, and the Rust side of the protocol it speaks.
//!
//! The bridge's source is in `bridge/` at the repository root. It speaks
//! JSON-RPC 2.0 on its stdin and stdout, one message per line, with requests
//! in both directions ([`codec`], [`peer`]); its logs go to stderr.
//! [`process`] starts it when first needed, checks [`PROTOCOL_VERSION`] and
//! [`BASELINE`] in `initialize`, and reports its exit so lost sessions can be
//! recovered. The methods are listed in `docs/server-orchestration.md`
//! ("Provider bridge").

pub mod codec;
pub mod peer;
pub mod process;

pub use codec::RpcError;
pub use peer::{CallError, Handler, NoRequests, Notification, Peer};
pub use process::{Bridge, BridgeError, Client, Command, Event, Options, StartError};

/// The protocol both sides speak. Bump it with any change to a method, its
/// params or its answer, in Rust and in `bridge/src/protocol.ts` together.
pub const PROTOCOL_VERSION: u64 = 25;

/// The upstream commit the bridge must be built from: tern's porting
/// baseline, so the adapters it runs are the ones the store and the wire
/// types were checked against.
pub const BASELINE: &str = include_str!("../../../UPSTREAM_REF").trim_ascii();

/// Time since `started` in milliseconds, to a tenth, for logs.
fn millis(started: tokio::time::Instant) -> String {
    format!("{:.1}", started.elapsed().as_secs_f64() * 1000.0)
}
