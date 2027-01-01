//! Why a request to a server failed, apart from the connection it went over: a
//! browser sends its requests itself and says how they went by the same words.

use serde_json::Value;

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum RpcError {
    /// An error the RPC declares, as the server encoded it. It shows as the
    /// server's own message when it has one.
    #[error("the server rejected the request: {}", reason(.0))]
    Failed(Value),
    /// An unexpected server failure. An unknown method or a payload the server
    /// cannot decode also ends this way.
    #[error("the server failed while handling the request: {}", reason(.0))]
    Defect(Value),
    #[error("the request was interrupted")]
    Interrupted,
    #[error("the connection closed: {0}")]
    Closed(String),
    #[error("the server's response did not have the expected shape: {0}")]
    Decode(String),
    #[error("the request payload could not be encoded: {0}")]
    Encode(String),
}

/// What a server error says, for people: its `message` when it has one, as
/// upstream's errors carry, or else the error as the server sent it. A launch
/// that failed during a step adds why, which its message leaves to the cause.
fn reason(error: &Value) -> String {
    let message = match error.get("message").and_then(Value::as_str) {
        Some(message) if !message.trim().is_empty() => message.to_owned(),
        _ => return error.to_string(),
    };
    match launch_failure(error) {
        Some(why) if why != message => format!("{message}: {why}"),
        _ => message,
    }
}

/// Why a launch failed: the cause of the `ThreadLaunchError` an
/// `OrchestrationV2ThreadLaunchError` wraps, as text or as an error's message.
fn launch_failure(error: &Value) -> Option<&str> {
    if error["_tag"] != "OrchestrationV2ThreadLaunchError"
        || error["cause"]["name"] != "ThreadLaunchError"
    {
        return None;
    }
    let cause = &error["cause"]["cause"];
    cause
        .as_str()
        .or_else(|| cause["message"].as_str())
        .map(str::trim)
        .filter(|why| !why.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_server_error_shows_its_message() {
        let error = RpcError::Failed(json!({
            "_tag": "OrchestrationV2DispatchCommandError",
            "commandType": "thread.settle",
            "message": "Thread t has a queued message.",
            "cause": { "message": "Failed to dispatch" },
        }));
        assert_eq!(
            error.to_string(),
            "the server rejected the request: Thread t has a queued message."
        );
    }

    #[test]
    fn a_failed_launch_shows_why() {
        let launch = |cause: Value| {
            RpcError::Failed(json!({
                "_tag": "OrchestrationV2ThreadLaunchError",
                "commandId": "c",
                "projectId": "p",
                "message": "Failed to launch thread",
                "cause": {
                    "name": "ThreadLaunchError",
                    "message": "Thread launch c failed during create-thread.",
                    "cause": cause,
                },
            }))
            .to_string()
        };
        assert_eq!(
            launch(json!("Project not found.")),
            "the server rejected the request: Failed to launch thread: Project not found."
        );
        assert_eq!(
            launch(json!({ "name": "GitCommandError", "message": "git failed" })),
            "the server rejected the request: Failed to launch thread: git failed"
        );
        // Nothing to add: the message alone.
        assert_eq!(
            launch(json!({ "name": "Defect" })),
            "the server rejected the request: Failed to launch thread"
        );
    }

    #[test]
    fn an_error_without_a_message_shows_whole() {
        let error = RpcError::Defect(json!({ "_tag": "Oops", "message": " " }));
        assert_eq!(
            error.to_string(),
            r#"the server failed while handling the request: {"_tag":"Oops","message":" "}"#
        );
    }
}
