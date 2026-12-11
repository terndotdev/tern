//! How tern-server writes what upstream writes: just enough of Effect Schema (`schema`) and
//! Effect's `Base64Url` (`encoding`), the Effect RPC envelope on `/ws` (`envelope`), the answer an RPC handler gives ([`Answer`]), times as
//! `toISOString` writes them (`time`), `encodeURIComponent` (`uri`), `util.stripVTControlCharacters` (`vt`), and the body of an HTTP
//! answer ([`Body`]). Every other server crate uses it.

pub mod encoding;
pub mod envelope;
pub mod github;
pub mod schema;
pub mod time;
pub mod uri;
pub mod vt;

use serde_json::Value;

/// How `orchestration.dispatchCommand` ends.
#[derive(Debug)]
pub enum Answer {
    Exit(Result<Value, Value>),
    /// An input the schema does not decode.
    Defect(String),
}

/// The body of a response own mode sends.
pub type Body = http_body_util::combinators::BoxBody<bytes::Bytes, hyper::Error>;
