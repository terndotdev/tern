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

    /// What the failure's causes say, outermost first: the text each encoded cause carries (the
    /// agent's answer, why its process did not start or what it printed as it exited). The
    /// failure's own message names only the operation, so this is the part that says why.
    pub fn causes(&self) -> Vec<String> {
        let mut causes: Vec<String> = Vec::new();
        let mut next = self.data().and_then(|data| data.get("cause"));
        while let Some(cause) = next {
            if let Some(text) = cause_text(cause)
                && causes.last() != Some(&text)
            {
                causes.push(text);
            }
            next = cause.get("cause").filter(|deeper| deeper.is_object());
        }
        causes
    }

    /// The failure as a person reads it: its message, then each cause on a line of its own,
    /// then what to do about the innermost one when tern knows.
    pub fn explained(&self) -> String {
        let mut text = self.to_string();
        for cause in self.causes() {
            text.push('\n');
            text.push_str(&cause);
        }
        if let Some(advice) = self.innermost_tag().and_then(advice) {
            text.push('\n');
            text.push_str(advice);
        }
        text
    }

    /// The `_tag` of the deepest cause that has one.
    fn innermost_tag(&self) -> Option<&str> {
        let mut tag = None;
        let mut next = self.data().and_then(|data| data.get("cause"));
        while let Some(cause) = next {
            if let Some(found) = cause.get("_tag").and_then(Value::as_str) {
                tag = Some(found);
            }
            next = cause.get("cause").filter(|deeper| deeper.is_object());
        }
        tag
    }
}

/// The text an encoded cause carries: its message, or the agent's own for an answer, or the
/// detail of a transport failure, trimmed.
fn cause_text(cause: &Value) -> Option<String> {
    ["message", "errorMessage", "detail"]
        .iter()
        .filter_map(|key| cause.get(*key).and_then(Value::as_str))
        .map(str::trim)
        .find(|text| !text.is_empty())
        .map(str::to_owned)
}

/// What to do about a failure whose deepest cause is `tag`.
fn advice(tag: &str) -> Option<&'static str> {
    match tag {
        "AcpSpawnError" => Some(
            "The agent's program could not be started. Check that it is installed and that its path in Settings, Providers is right, then try again.",
        ),
        "AcpProcessExitedError" => Some(
            "The agent stopped while it was starting. Check that it runs and is signed in from a terminal, then try again.",
        ),
        _ => None,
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

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn failed(message: &str, data: Value) -> AdapterError {
        let mut failure = RpcError::new(RpcError::FAILED, message);
        failure.data = Some(data);
        AdapterError::Failed(failure)
    }

    #[test]
    fn a_failure_says_why_after_what_failed() {
        let error = failed(
            "Failed to open antigravity provider session ps1.",
            json!({
                "_tag": "ProviderAdapterOpenSessionError",
                "cause": {
                    "_tag": "AcpTransportError",
                    "detail": "The agy CLI is not installed or was not found on PATH.",
                    "message": "ACP transport operation failed: The agy CLI is not installed or was not found on PATH.",
                },
            }),
        );
        assert_eq!(
            error.explained(),
            "Failed to open antigravity provider session ps1. (-32000)\n\
             ACP transport operation failed: The agy CLI is not installed or was not found on PATH."
        );
    }

    #[test]
    fn a_program_that_did_not_start_says_what_to_do() {
        let error = failed(
            "Failed to open acpRegistry provider session ps1.",
            json!({
                "_tag": "ProviderAdapterOpenSessionError",
                "cause": {
                    "_tag": "AcpSpawnError",
                    "command": "/missing/agent",
                    "cause": { "message": "No such file or directory (os error 2)" },
                    "message": "Failed to spawn ACP process for command: /missing/agent",
                },
            }),
        );
        let explained = error.explained();
        let lines: Vec<&str> = explained.lines().collect();
        assert_eq!(
            &lines[1..3],
            [
                "Failed to spawn ACP process for command: /missing/agent",
                "No such file or directory (os error 2)",
            ]
        );
        assert!(lines[3].starts_with("The agent's program could not be started."));
    }
}
