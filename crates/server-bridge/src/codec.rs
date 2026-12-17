//! JSON-RPC 2.0 messages, one per line (NDJSON), as the bridge and Codex's
//! app-server both frame them.
//!
//! A line holds one message. Batches are not used by either side, so a line
//! holding an array is refused.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// A request id. Rust numbers its own requests; the bridge may use either
/// form, and its answer must carry the id back as it came.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Id {
    Number(i64),
    String(String),
}

impl std::fmt::Display for Id {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Number(number) => write!(f, "{number}"),
            Self::String(text) => write!(f, "{text:?}"),
        }
    }
}

/// The error a request ends with.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
    /// For an adapter's failure, the error encoded with its schema
    /// (`ProviderAdapterV2Error`), so it reads as upstream's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

impl RpcError {
    /// The method is not one the other side serves.
    pub const METHOD_NOT_FOUND: i64 = -32601;
    /// The params do not fit the method.
    pub const INVALID_PARAMS: i64 = -32602;
    /// The side answering failed in a way it did not expect.
    pub const INTERNAL: i64 = -32603;
    /// The request was cancelled with `$/cancelRequest` before it finished.
    pub const CANCELLED: i64 = -32800;
    /// The method ran and failed; `data` holds the failure.
    pub const FAILED: i64 = -32000;
    /// The session runtime has no such operation, as an adapter may leave
    /// optional ones out.
    pub const UNSUPPORTED: i64 = -32001;

    pub fn new(code: i64, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            data: None,
        }
    }

    pub fn method_not_found(method: &str) -> Self {
        Self::new(Self::METHOD_NOT_FOUND, format!("unknown method {method}"))
    }
}

/// Cancels the request whose id it names. Either side may send it; the other
/// answers the request with [`RpcError::CANCELLED`] unless it already
/// answered.
pub const CANCEL: &str = "$/cancelRequest";

/// One line of the stream.
#[derive(Debug, Clone, PartialEq)]
pub enum Message {
    Request {
        id: Id,
        method: String,
        params: Value,
    },
    Notification {
        method: String,
        params: Value,
    },
    Response {
        id: Id,
        outcome: Result<Value, RpcError>,
    },
}

#[derive(Serialize, Deserialize)]
struct Wire {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    jsonrpc: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    id: Option<Id>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    method: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    params: Option<Value>,
    // `result: null` is a result, so its presence is kept apart from its value.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    error: Option<RpcError>,
}

fn present<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<Value>, D::Error> {
    Value::deserialize(deserializer).map(Some)
}

/// Why a line is not a message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodeError(pub String);

impl std::fmt::Display for DecodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Both transports use newline-delimited JSON-RPC. Codex omits the version
/// and an empty notification payload; the bridge requires a version.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum WireFormat {
    Bridge,
    Codex,
}

impl Message {
    /// Reads one line, without its newline.
    pub fn decode(line: &str) -> Result<Self, DecodeError> {
        Self::decode_as(line, WireFormat::Bridge)
    }

    pub fn decode_as(line: &str, format: WireFormat) -> Result<Self, DecodeError> {
        let wire: Wire =
            serde_json::from_str(line).map_err(|error| DecodeError(error.to_string()))?;
        let version_ok = match &wire.jsonrpc {
            Some(version) => version == "2.0",
            None => format == WireFormat::Codex,
        };
        if !version_ok {
            return Err(DecodeError(format!("jsonrpc is {:?}", wire.jsonrpc)));
        }
        let params = wire.params.unwrap_or(Value::Null);
        match (wire.id, wire.method, wire.result, wire.error) {
            (Some(id), Some(method), None, None) => Ok(Self::Request { id, method, params }),
            (None, Some(method), None, None) => Ok(Self::Notification { method, params }),
            (Some(id), None, Some(result), None) => Ok(Self::Response {
                id,
                outcome: Ok(result),
            }),
            (Some(id), None, None, Some(error)) => Ok(Self::Response {
                id,
                outcome: Err(error),
            }),
            _ => Err(DecodeError(
                "neither a request, a notification nor a response".to_owned(),
            )),
        }
    }

    /// Writes the message as one line, newline included.
    pub fn encode(&self) -> String {
        self.encode_as(WireFormat::Bridge)
    }

    pub fn encode_as(&self, format: WireFormat) -> String {
        let jsonrpc = (format == WireFormat::Bridge).then(|| Value::String("2.0".to_owned()));
        let wire = match self {
            Self::Request { id, method, params } => Wire {
                jsonrpc,
                id: Some(id.clone()),
                method: Some(method.clone()),
                params: Some(params.clone()),
                result: None,
                error: None,
            },
            Self::Notification { method, params } => Wire {
                jsonrpc,
                id: None,
                method: Some(method.clone()),
                params: (format == WireFormat::Bridge || !params.is_null()).then(|| params.clone()),
                result: None,
                error: None,
            },
            Self::Response { id, outcome } => Wire {
                jsonrpc,
                id: Some(id.clone()),
                method: None,
                params: None,
                result: outcome.as_ref().ok().cloned(),
                error: outcome.as_ref().err().cloned(),
            },
        };
        // Compact JSON escapes every newline inside strings, so the line ends
        // only where the message does.
        #[expect(
            clippy::expect_used,
            reason = "Wire serializes only primitives and JSON values with string keys into an in-memory buffer"
        )]
        let mut line = serde_json::to_string(&wire).expect("a JSON-RPC message serializes");
        line.push('\n');
        line
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn codex_frames_keep_the_bridge_version_check_strict() {
        let initialized = Message::Notification {
            method: "initialized".to_owned(),
            params: Value::Null,
        };
        let frame = initialized.encode_as(WireFormat::Codex);
        assert_eq!(frame, "{\"method\":\"initialized\"}\n");
        assert_eq!(
            Message::decode_as(&frame, WireFormat::Codex).unwrap(),
            initialized
        );
        assert!(Message::decode(&frame).is_err());
        assert!(
            Message::decode_as(
                r#"{"jsonrpc":null,"id":1,"result":null}"#,
                WireFormat::Codex
            )
            .is_err()
        );
        assert!(
            Message::decode_as(
                r#"{"jsonrpc":"1.0","id":1,"result":null}"#,
                WireFormat::Codex
            )
            .is_err()
        );
    }

    #[test]
    fn a_null_result_is_a_result() {
        let message = Message::decode(r#"{"jsonrpc":"2.0","id":3,"result":null}"#).unwrap();
        assert_eq!(
            message,
            Message::Response {
                id: Id::Number(3),
                outcome: Ok(Value::Null)
            }
        );
        assert_eq!(
            message.encode(),
            "{\"jsonrpc\":\"2.0\",\"id\":3,\"result\":null}\n"
        );
    }

    #[test]
    fn requests_notifications_and_errors_read_back_as_written() {
        for message in [
            Message::Request {
                id: Id::String("a".into()),
                method: "turn.start".into(),
                params: json!({ "text": "line one\nline two" }),
            },
            Message::Notification {
                method: "session.event".into(),
                params: json!([1, 2]),
            },
            Message::Response {
                id: Id::Number(7),
                outcome: Err(RpcError {
                    code: RpcError::FAILED,
                    message: "failed".into(),
                    data: Some(json!({ "_tag": "ProviderAdapterProtocolError" })),
                }),
            },
        ] {
            let line = message.encode();
            assert_eq!(line.matches('\n').count(), 1, "{line}");
            assert_eq!(Message::decode(line.trim_end()).unwrap(), message);
        }
    }

    #[test]
    fn lines_that_are_not_one_message_are_refused() {
        for line in [
            "",
            "[]",
            r#"{"jsonrpc":"1.0","method":"x"}"#,
            r#"{"jsonrpc":"2.0"}"#,
            r#"{"jsonrpc":"2.0","id":1,"result":1,"error":{"code":1,"message":""}}"#,
            r#"{"jsonrpc":"2.0","method":"x","result":1}"#,
        ] {
            assert!(Message::decode(line).is_err(), "{line}");
        }
    }
}
