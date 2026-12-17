//! `AcpError` (`packages/effect-acp/src/errors.ts`): why an ACP call or connection failed, with
//! the message upstream's error classes give, which reaches what tern stores of a failure.

use serde_json::{Map, Value, json};
use tern_server_bridge::codec::RpcError;

/// An ACP failure, by upstream's tag.
#[derive(Debug, Clone, PartialEq)]
pub enum AcpError {
    /// `AcpRequestError`: the agent, or this client, answered a request with an error.
    Request {
        code: i64,
        message: String,
        /// Boxed, so the error stays small.
        data: Option<Box<Value>>,
        method: Option<String>,
    },
    /// `AcpSpawnError`: the agent did not start.
    Spawn {
        command: Option<String>,
        cause: String,
    },
    /// `AcpProcessExitedError`: the agent's process ended.
    ProcessExited {
        code: Option<i32>,
        signal: Option<String>,
        stderr: Option<String>,
    },
    /// `AcpTransportError`.
    Transport {
        operation: Option<&'static str>,
        method: Option<String>,
        detail: Option<String>,
    },
}

impl AcpError {
    /// A transport failure with only its detail.
    pub fn transport(detail: impl Into<String>) -> Self {
        Self::Transport {
            operation: None,
            method: None,
            detail: Some(detail.into()),
        }
    }

    /// A call that got no answer in time or at all.
    pub fn call(method: &str, detail: impl Into<String>) -> Self {
        Self::Transport {
            operation: Some("call-rpc"),
            method: Some(method.to_owned()),
            detail: Some(detail.into()),
        }
    }

    /// The agent's process ended, before its exit status is known.
    pub fn process_exited() -> Self {
        Self::ProcessExited {
            code: None,
            signal: None,
            stderr: None,
        }
    }

    /// The agent's error answer to `method` (`fromProtocolError`).
    pub fn request(error: RpcError, method: &str) -> Self {
        Self::Request {
            code: error.code,
            message: error.message,
            data: error.data.map(Box::new),
            method: Some(method.to_owned()),
        }
    }

    /// An error this client raises with a JSON-RPC code.
    pub fn code(code: i64, message: impl Into<String>) -> Self {
        Self::Request {
            code,
            message: message.into(),
            data: None,
            method: None,
        }
    }

    /// `AcpRequestError.invalidParams`.
    pub fn invalid_params(message: impl Into<String>) -> Self {
        Self::code(-32602, message)
    }

    /// `AcpRequestError.methodNotFound`.
    pub fn method_not_found(method: &str) -> Self {
        Self::code(-32601, format!("Method not found: {method}"))
    }

    /// `AcpRequestError.internalError`.
    pub fn internal(message: impl Into<String>) -> Self {
        Self::code(-32603, message)
    }

    /// Its tag.
    pub fn tag(&self) -> &'static str {
        match self {
            Self::Request { .. } => "AcpRequestError",
            Self::Spawn { .. } => "AcpSpawnError",
            Self::ProcessExited { .. } => "AcpProcessExitedError",
            Self::Transport { .. } => "AcpTransportError",
        }
    }

    /// The JSON-RPC code of a request error.
    pub fn request_code(&self) -> Option<i64> {
        match self {
            Self::Request { code, .. } => Some(*code),
            _ => None,
        }
    }

    /// The method the failure is about, when it names one.
    pub fn method(&self) -> Option<&str> {
        match self {
            Self::Request { method, .. } | Self::Transport { method, .. } => method.as_deref(),
            _ => None,
        }
    }

    /// The error as the agent sees it when this client fails a request it asked
    /// (`toProtocolError`).
    pub fn to_rpc_error(&self) -> RpcError {
        match self {
            Self::Request {
                code,
                message,
                data,
                ..
            } => RpcError {
                code: *code,
                message: message.clone(),
                data: data.as_deref().cloned(),
            },
            other => RpcError::new(-32603, other.to_string()),
        }
    }

    /// The error encoded with upstream's schema, as a cause in an adapter error.
    pub fn encode(&self) -> Value {
        let mut fields = Map::new();
        fields.insert("_tag".into(), json!(self.tag()));
        match self {
            Self::Request {
                code,
                message,
                data,
                method,
            } => {
                fields.insert("code".into(), json!(code));
                fields.insert("errorMessage".into(), json!(message));
                if let Some(data) = data {
                    fields.insert("data".into(), (**data).clone());
                }
                if let Some(method) = method {
                    fields.insert("method".into(), json!(method));
                }
            }
            Self::Spawn { command, cause } => {
                if let Some(command) = command {
                    fields.insert("command".into(), json!(command));
                }
                fields.insert("cause".into(), json!({ "message": cause }));
            }
            Self::ProcessExited {
                code,
                signal,
                stderr,
            } => {
                if let Some(code) = code {
                    fields.insert("code".into(), json!(code));
                }
                if let Some(signal) = signal {
                    fields.insert("signal".into(), json!(signal));
                }
                if let Some(stderr) = stderr {
                    fields.insert("stderr".into(), json!(stderr));
                }
            }
            Self::Transport {
                operation,
                method,
                detail,
            } => {
                if let Some(operation) = operation {
                    fields.insert("operation".into(), json!(operation));
                }
                if let Some(method) = method {
                    fields.insert("method".into(), json!(method));
                }
                if let Some(detail) = detail {
                    fields.insert("detail".into(), json!(detail));
                }
            }
        }
        fields.insert("message".into(), json!(self.to_string()));
        Value::Object(fields)
    }
}

impl std::fmt::Display for AcpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Request { message, .. } => f.write_str(message),
            Self::Spawn { command, .. } => match command {
                Some(command) => write!(f, "Failed to spawn ACP process for command: {command}"),
                None => f.write_str("Failed to spawn ACP process"),
            },
            Self::ProcessExited {
                code,
                signal,
                stderr,
            } => {
                match (signal, code) {
                    (Some(signal), _) => write!(f, "ACP process exited after signal {signal}")?,
                    (None, Some(code)) => write!(f, "ACP process exited with code {code}")?,
                    (None, None) => f.write_str("ACP process exited")?,
                }
                match stderr.as_deref().map(str::trim) {
                    Some(excerpt) if !excerpt.is_empty() => write!(f, "\n{excerpt}"),
                    _ => Ok(()),
                }
            }
            Self::Transport {
                operation,
                method,
                detail,
            } => {
                f.write_str("ACP transport operation")?;
                if let Some(operation) = operation {
                    write!(f, " {operation}")?;
                }
                f.write_str(" failed")?;
                if let Some(method) = method {
                    write!(f, " for method {method}")?;
                }
                if let Some(detail) = detail {
                    write!(f, ": {}", detail.strip_suffix('.').unwrap_or(detail))?;
                }
                f.write_str(".")
            }
        }
    }
}

impl std::error::Error for AcpError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_read_as_upstream_writes_them() {
        assert_eq!(
            AcpError::call("session/load", "session/load timed out after replay idle").to_string(),
            "ACP transport operation call-rpc failed for method session/load: session/load timed out after replay idle."
        );
        assert_eq!(
            AcpError::transport("The ACP session runtime is closed.").to_string(),
            "ACP transport operation failed: The ACP session runtime is closed."
        );
        let exited = AcpError::ProcessExited {
            code: Some(1),
            signal: None,
            stderr: Some(" boom \n".into()),
        };
        assert_eq!(exited.to_string(), "ACP process exited with code 1\nboom");
    }
}
