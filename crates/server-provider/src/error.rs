//! `ProviderAdapterV2Error` as the seam carries it.

use serde_json::Value;
use tern_server_bridge::{BridgeError, CallError, RpcError};

/// `ProviderAdapterSteerDeclinedError`: the provider would not take a steer now.
pub const STEER_DECLINED: &str = "ProviderAdapterSteerDeclinedError";
/// `ProviderAdapterSessionStoppedError`: no running session owns the thread.
pub const SESSION_STOPPED: &str = "ProviderAdapterSessionStoppedError";
/// `ProviderAdapterThreadInUseError`: another process owns writes on the native thread.
pub const THREAD_IN_USE: &str = "ProviderAdapterThreadInUseError";
/// `ProviderMcpSignInError`: an MCP server's sign-in failed, with its own fields.
pub const MCP_SIGN_IN: &str = "ProviderMcpSignInError";

/// Why an adapter gave no answer. Its text is what the bridge's error says, so what tern stores
/// and shows of a failure does not depend on which adapter ran.
#[derive(Debug, Clone, PartialEq)]
pub enum AdapterError {
    /// The adapter cannot run: the bridge did not start, or no adapter is attached.
    Unavailable(String),
    /// The adapter ran the request and it failed. For an adapter's own failure, `data` is
    /// upstream's tagged error encoded with its schema (`_tag` and its fields); a session
    /// without an optional operation fails with [`RpcError::UNSUPPORTED`].
    Failed(RpcError),
    /// The adapter's runtime went away before it answered.
    Closed,
}

impl AdapterError {
    /// The failure the adapter answered with.
    pub fn failure(&self) -> Option<&RpcError> {
        match self {
            Self::Failed(failure) => Some(failure),
            _ => None,
        }
    }

    /// The failure's encoded error, when the adapter described it.
    pub fn data(&self) -> Option<&Value> {
        self.failure()?.data.as_ref()
    }

    /// The `_tag` of upstream's error the failure is.
    pub fn tag(&self) -> Option<&str> {
        self.data()?.get("_tag")?.as_str()
    }
}

impl std::fmt::Display for AdapterError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unavailable(reason) => f.write_str(reason),
            Self::Failed(failure) => CallError::Failed(failure.clone()).fmt(f),
            Self::Closed => CallError::Closed.fmt(f),
        }
    }
}

impl std::error::Error for AdapterError {}

impl From<BridgeError> for AdapterError {
    fn from(error: BridgeError) -> Self {
        match error {
            BridgeError::Start(error) => Self::Unavailable(error.to_string()),
            BridgeError::Call(error) => error.into(),
        }
    }
}

impl From<CallError> for AdapterError {
    fn from(error: CallError) -> Self {
        match error {
            CallError::Failed(failure) => Self::Failed(failure),
            CallError::Closed => Self::Closed,
        }
    }
}
