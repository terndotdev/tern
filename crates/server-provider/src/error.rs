//! `ProviderAdapterV2Error` as the seam carries it.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tern_server_bridge::{CallError, RpcError};

/// `ProviderAdapterSteerDeclinedError`: the provider would not take a steer now.
pub const STEER_DECLINED: &str = "ProviderAdapterSteerDeclinedError";
/// `ProviderAdapterSessionStoppedError`: no running session owns the thread.
pub const SESSION_STOPPED: &str = "ProviderAdapterSessionStoppedError";
/// `ProviderAdapterThreadInUseError`: another process owns writes on the native thread.
pub const THREAD_IN_USE: &str = "ProviderAdapterThreadInUseError";
/// `ProviderMcpSignInError`: an MCP server's sign-in failed, with its own fields.
pub const MCP_SIGN_IN: &str = "ProviderMcpSignInError";

/// The reason of a `ProviderAdapterProtocolError` that refuses a turn while another still runs.
pub const PREVIOUS_TURN_ACTIVE: &str = "previous_turn_active";

/// The turn an adapter still runs when it refuses another
/// ([`previous_turn_active`](crate::adapter_error::previous_turn_active)).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunningTurn {
    pub provider_turn_id: String,
    /// The run it was started for, and the attempt of that run.
    pub run_id: String,
    pub attempt_id: String,
}

impl RunningTurn {
    /// The turn `provider_turn_id`, started with `input`.
    pub fn started_with(provider_turn_id: &str, input: &Value) -> Self {
        let id = |key: &str| input[key].as_str().unwrap_or_default().to_owned();
        Self {
            provider_turn_id: provider_turn_id.to_owned(),
            run_id: id("runId"),
            attempt_id: id("attemptId"),
        }
    }
}

/// Why an adapter gave no answer. Its text is what upstream's error says, so what tern stores
/// and shows of a failure matches upstream's.
#[derive(Debug, Clone, PartialEq)]
pub enum AdapterError {
    /// The adapter cannot run the instance, with why in words for the person.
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

    /// The turn that kept this one from starting, when that is why it failed.
    pub fn running_turn(&self) -> Option<RunningTurn> {
        let cause = self.data()?.get("cause")?;
        if cause["reason"] != PREVIOUS_TURN_ACTIVE {
            return None;
        }
        RunningTurn::deserialize(&cause["activeTurn"]).ok()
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
