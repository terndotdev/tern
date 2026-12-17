//! The thread's MCP endpoint over HTTP: one POST per JSON-RPC message, and the messages its
//! answer carries (`responsePayloads`), from a JSON body or an event stream.

use std::collections::VecDeque;

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::header;
use hyper::{Method, Request, Response, StatusCode, Uri};
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::rt::TokioExecutor;
use serde_json::Value;

use super::BridgeError;

/// `MCP_TOOL_EXPOSURE_HEADER`.
pub(crate) const TOOL_EXPOSURE_HEADER: &str = "tern-tool-exposure";

/// What the MCP endpoint is sent with: the session it opened and the protocol it answered.
#[derive(Debug, Clone, Default)]
pub(crate) struct McpSession {
    pub id: Option<String>,
    pub protocol_version: Option<String>,
}

impl McpSession {
    /// `mcp-session-id` from an answer, once the endpoint sends one.
    pub(crate) fn adopt(&mut self, response: &Response<Incoming>) {
        if let Some(id) = response
            .headers()
            .get("mcp-session-id")
            .and_then(|id| id.to_str().ok())
        {
            self.id = Some(id.to_owned());
        }
    }

    /// `protocolVersionOf`: an `initialize` answer's protocol version.
    pub(crate) fn note_protocol_version(&mut self, entry: &Value) {
        if let Some(version) = entry["result"]["protocolVersion"]
            .as_str()
            .filter(|version| !version.is_empty())
        {
            self.protocol_version = Some(version.to_owned());
        }
    }

    fn headers(&self) -> Vec<(&'static str, String)> {
        let mut headers = Vec::new();
        if let Some(id) = &self.id {
            headers.push(("mcp-session-id", id.clone()));
        }
        if let Some(version) = &self.protocol_version {
            headers.push(("mcp-protocol-version", version.clone()));
        }
        headers
    }
}

/// The endpoint and the authorization every request carries.
#[derive(Clone)]
pub(crate) struct Endpoint {
    client: Client<HttpConnector, Full<Bytes>>,
    uri: Uri,
    authorization: String,
}

impl Endpoint {
    pub(crate) fn new(endpoint: &str, authorization: &str) -> Result<Self, BridgeError> {
        let uri = endpoint
            .parse::<Uri>()
            .map_err(|error| BridgeError::new(format!("Invalid MCP endpoint: {error}")))?;
        Ok(Self {
            client: Client::builder(TokioExecutor::new()).build_http(),
            uri,
            authorization: authorization.to_owned(),
        })
    }

    /// POSTs one JSON-RPC message, with `extra` headers.
    pub(crate) async fn post(
        &self,
        session: &McpSession,
        extra: &[(&'static str, String)],
        body: String,
    ) -> Result<Response<Incoming>, BridgeError> {
        let mut request = Request::builder()
            .method(Method::POST)
            .uri(self.uri.clone())
            .header(header::CONTENT_TYPE, "application/json");
        for (name, value) in self.headers(session).iter().chain(extra) {
            request = request.header(*name, value);
        }
        let request = request
            .body(Full::new(Bytes::from(body)))
            .map_err(BridgeError::of)?;
        self.client.request(request).await.map_err(BridgeError::of)
    }

    /// DELETEs the session the endpoint opened; what it answers does not matter.
    pub(crate) async fn delete(&self, session: &McpSession) {
        let Ok(request) = self
            .headers(session)
            .iter()
            .fold(
                Request::builder()
                    .method(Method::DELETE)
                    .uri(self.uri.clone()),
                |request, (name, value)| request.header(*name, value),
            )
            .body(Full::new(Bytes::new()))
        else {
            return;
        };
        if let Ok(response) = self.client.request(request).await {
            discard(response).await;
        }
    }

    fn headers(&self, session: &McpSession) -> Vec<(&'static str, String)> {
        let mut headers = vec![
            ("accept", "application/json, text/event-stream".to_owned()),
            ("authorization", self.authorization.clone()),
        ];
        headers.extend(session.headers());
        headers
    }
}

/// `discardResponseBody`.
pub(crate) async fn discard(response: Response<Incoming>) {
    let _ = response.into_body().collect().await;
}

/// `responsePayloads`: the JSON-RPC messages of an answer, as they arrive. A 202 or 204 has
/// none; an event stream has one per event; any other body is one message, or none if blank.
pub(crate) struct Payloads {
    body: Option<Incoming>,
    events: Option<EventStream>,
    ready: VecDeque<String>,
}

impl Payloads {
    pub(crate) fn of(response: Response<Incoming>) -> Self {
        let status = response.status();
        let streams = response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|kind| kind.to_str().ok())
            .and_then(|kind| kind.split(';').next())
            .is_some_and(|kind| kind.trim().eq_ignore_ascii_case("text/event-stream"));
        let empty = status == StatusCode::ACCEPTED || status == StatusCode::NO_CONTENT;
        Self {
            body: (!empty).then(|| response.into_body()),
            events: streams.then(EventStream::default),
            ready: VecDeque::new(),
        }
    }

    pub(crate) async fn next(&mut self) -> Option<Result<Value, BridgeError>> {
        let Some(events) = self.events.as_mut() else {
            let body = self.body.take()?;
            let bytes = match body.collect().await {
                Ok(collected) => collected.to_bytes(),
                Err(error) => return Some(Err(BridgeError::of(error))),
            };
            let text = String::from_utf8_lossy(&bytes);
            if text.trim().is_empty() {
                return None;
            }
            return Some(serde_json::from_str(&text).map_err(BridgeError::of));
        };
        loop {
            if let Some(data) = self.ready.pop_front() {
                return Some(serde_json::from_str(&data).map_err(BridgeError::of));
            }
            let frame = self.body.as_mut()?.frame().await;
            match frame {
                None => {
                    self.body = None;
                    return None;
                }
                Some(Err(error)) => {
                    self.body = None;
                    return Some(Err(BridgeError::of(error)));
                }
                Some(Ok(frame)) => {
                    if let Ok(data) = frame.into_data() {
                        self.ready.extend(events.push(&data));
                    }
                }
            }
        }
    }
}

/// An event stream's `data`, event by event (`sseDataLines`): an event ends at a blank line,
/// and its `data:` lines are joined with newlines. An event with no data is skipped, and one the
/// stream ends inside is dropped.
#[derive(Default)]
pub(crate) struct EventStream {
    pending: Vec<u8>,
    lines: Vec<String>,
}

impl EventStream {
    pub(crate) fn push(&mut self, chunk: &[u8]) -> Vec<String> {
        self.pending.extend_from_slice(chunk);
        let mut events = Vec::new();
        let mut start = 0;
        let mut at = 0;
        while at < self.pending.len() {
            let byte = self.pending[at];
            if byte != b'\n' && byte != b'\r' {
                at += 1;
                continue;
            }
            // A `\r` that ends the chunk may be the start of `\r\n`.
            if byte == b'\r' && at + 1 == self.pending.len() {
                break;
            }
            let end = if byte == b'\r' && self.pending[at + 1] == b'\n' {
                at + 2
            } else {
                at + 1
            };
            let line = String::from_utf8_lossy(&self.pending[start..at]).into_owned();
            self.line(line, &mut events);
            start = end;
            at = end;
        }
        self.pending.drain(..start);
        events
    }

    fn line(&mut self, line: String, events: &mut Vec<String>) {
        if !line.is_empty() {
            self.lines.push(line);
            return;
        }
        let data: Vec<&str> = self
            .lines
            .iter()
            .filter_map(|line| line.strip_prefix("data:"))
            .map(|data| data.trim_start_matches(|c: char| c.is_whitespace() || c == '\u{feff}'))
            .collect();
        let data = data.join("\n");
        self.lines.clear();
        if !data.is_empty() {
            events.push(data);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::EventStream;

    #[test]
    fn an_event_streams_data_is_read_across_chunks_and_line_endings() {
        let mut events = EventStream::default();
        assert!(events.push(b"event: message\r\ndata: {\"a\":").is_empty());
        assert!(events.push(b"1}\r").is_empty());
        assert_eq!(events.push(b"\n\r\n"), vec!["{\"a\":1}"]);
        assert_eq!(
            events.push(b"data: [1,\ndata:2]\n\n: comment\n\ndata: 3\r\r\n"),
            vec!["[1,\n2]", "3"]
        );
        // An event the stream ends inside is dropped.
        assert!(events.push(b"data: 4\n").is_empty());
    }
}
