#![warn(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! How tern-server writes what upstream writes: just enough of Effect Schema (`schema`) and
//! Effect's `Base64Url` (`encoding`), the Effect RPC envelope on `/ws` (`envelope`), the answer an RPC handler gives ([`Answer`]), times as
//! `toISOString` writes them (`time`), `encodeURIComponent` (`uri`), `util.stripVTControlCharacters` (`vt`), and the body of an HTTP
//! answer (`Body`, behind the `http` feature), and the names of tern's own MCP tools (`own_tools`). Every other server crate uses it.

pub mod encoding;
pub mod envelope;
pub mod github;
pub mod own_tools;
pub mod schema;
pub mod time;
pub mod uri;
pub mod vt;

use serde_json::Value;

/// What a failed turn reports when no message is available.
pub const MISSING_TURN_FAILURE_MESSAGE: &str = "The turn failed without an error message.";

/// A failed turn's wire diagnostic when no details were recorded.
pub fn unknown_turn_failure() -> Value {
    serde_json::json!({
        "class": "unknown",
        "message": MISSING_TURN_FAILURE_MESSAGE,
        "code": null,
        "retryable": null,
    })
}

/// How `orchestration.dispatchCommand` ends.
#[derive(Debug)]
pub enum Answer {
    Exit(Result<Value, Value>),
    /// An input the schema does not decode.
    Defect(String),
}

/// The body of a response own mode sends.
#[cfg(feature = "http")]
pub type Body = http_body_util::combinators::BoxBody<bytes::Bytes, hyper::Error>;
