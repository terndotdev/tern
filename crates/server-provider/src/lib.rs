//! The adapter seam (`docs/bridge-to-rust.md`, step 18a): what every provider adapter, Rust or
//! Node, sits behind.
//!
//! - [`adapter`]: the [`ProviderAdapter`] and [`SessionRuntime`] traits, ported from
//!   `ProviderAdapter.ts`.
//! - [`event`]: what sessions report ([`ProviderEvent`]) and how it reaches the server
//!   ([`SessionEvent`]); [`error`]: why an adapter did not answer.
//! - [`ids`]: the id allocator (`IdAllocator.ts`), so every adapter names its rows as upstream's
//!   does.
//! - [`runtime_requests`]: the questions and approvals a session waits on.
//! - [`registry`]: which adapter runs each instance; [`bridge`]: the adapter that reaches
//!   upstream's adapters in the bridge.

pub mod adapter;
pub mod bridge;
pub mod error;
pub mod event;
pub mod ids;
pub mod registry;
pub mod runtime_requests;
pub mod t3_mcp_tools;
pub mod tool_activity;

pub use adapter::{Answer, Opened, Operation, ProviderAdapter, SessionRuntime};
pub use bridge::BridgeAdapter;
pub use error::AdapterError;
pub use event::{EventSink, ProviderEvent, SessionEvent};
pub use registry::Registry;
pub use runtime_requests::RuntimeRequests;
