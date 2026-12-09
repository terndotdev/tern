//! Streamable HTTP framing and transport sessions. The caller supplies an authenticated
//! namespace and handles the tool methods, so a transport session never grants access.
use std::collections::HashMap;
use std::future::Future;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use bytes::Bytes;
use http_body_util::{BodyExt, Limited, StreamBody};
use hyper::body::Frame;
use hyper::{Method, Request, Response, StatusCode, body::Incoming, header};
use serde_json::{Value, json};
use tokio::sync::watch;

use super::{empty, json_response};
use tern_server_wire::Body;

const STATEFUL: &str = "2025-06-18";
const STATELESS: &str = "2026-07-28";
const SESSION_ID: &str = "mcp-session-id";
const PROTOCOL_VERSION: &str = "mcp-protocol-version";
const SESSION_IDLE: Duration = Duration::from_secs(24 * 60 * 60);
const BODY_LIMIT: usize = 4 * 1024 * 1024;

#[derive(Default)]
pub struct Transport {
    sessions: Mutex<HashMap<String, Session>>,
}

struct Session {
    namespace: String,
    last_request: Instant,
    changes: watch::Sender<()>,
}

impl Transport {
    /// Checks and refreshes the session under one guard. A credential can terminate only its
    /// own sessions.
    fn access(&self, id: &str, namespace: &str, terminate: bool) -> bool {
        let mut sessions = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(session) = sessions.get_mut(id) else {
            return false;
        };
        if session.namespace != namespace || session.last_request.elapsed() >= SESSION_IDLE {
            return false;
        }
        if terminate {
            sessions.remove(id);
        } else {
            session.last_request = Instant::now();
        }
        true
    }

    fn initialize(&self, namespace: &str) -> Option<String> {
        let mut sessions = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
        sessions.retain(|_, session| session.last_request.elapsed() < SESSION_IDLE);
        if sessions.len() >= 4096
            || sessions
                .values()
                .filter(|session| session.namespace == namespace)
                .count()
                >= 16
        {
            return None;
        }
        let id = uuid::Uuid::new_v4().to_string();
        sessions.insert(
            id.clone(),
            Session {
                namespace: namespace.to_owned(),
                last_request: Instant::now(),
                changes: watch::channel(()).0,
            },
        );
        Some(id)
    }

    pub(crate) fn revoke(&self, namespace: &str) {
        self.sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|_, session| session.namespace != namespace);
    }

    pub fn tools_changed(&self, namespace: &str) {
        let sessions = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
        for session in sessions
            .values()
            .filter(|session| session.namespace == namespace)
        {
            session.changes.send_replace(());
        }
    }

    fn events(&self, id: &str, namespace: &str) -> Response<Body> {
        let receiver = {
            let mut sessions = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
            let Some(session) = sessions.get_mut(id).filter(|session| {
                session.namespace == namespace && session.last_request.elapsed() < SESSION_IDLE
            }) else {
                return empty(StatusCode::NOT_FOUND);
            };
            session.last_request = Instant::now();
            session.changes.subscribe()
        };
        let frames =
            futures_util::stream::unfold((receiver, true), |(mut receiver, first)| async move {
                let event = if first {
                    ": connected\n\n"
                } else {
                    match tokio::time::timeout(Duration::from_secs(25), receiver.changed()).await {
                        Ok(Ok(())) => concat!(
                            "event: message\ndata: ",
                            r#"{"jsonrpc":"2.0","method":"notifications/tools/list_changed"}"#,
                            "\n\n"
                        ),
                        Ok(Err(_)) => return None,
                        Err(_) => ": keepalive\n\n",
                    }
                };
                Some((
                    Ok(Frame::data(Bytes::from_static(event.as_bytes()))),
                    (receiver, false),
                ))
            });
        let mut response = Response::new(StreamBody::new(frames).boxed());
        response.headers_mut().insert(
            header::CONTENT_TYPE,
            header::HeaderValue::from_static("text/event-stream"),
        );
        response.headers_mut().insert(
            header::CACHE_CONTROL,
            header::HeaderValue::from_static("no-store"),
        );
        response
    }

    pub async fn serve<F, Answer>(
        &self,
        request: Request<Incoming>,
        namespace: &str,
        dispatch: F,
    ) -> Response<Body>
    where
        F: FnOnce(String, Value) -> Answer,
        Answer: Future<Output = Result<Value, (i32, String)>>,
    {
        let (parts, body) = request.into_parts();
        let session = parts
            .headers
            .get(SESSION_ID)
            .and_then(|value| value.to_str().ok());
        let protocol = match parts.headers.get(PROTOCOL_VERSION) {
            None => STATEFUL,
            Some(version) if version == STATEFUL => STATEFUL,
            Some(version) if version == STATELESS => STATELESS,
            Some(_) => return empty(StatusCode::BAD_REQUEST),
        };
        if parts.method == Method::DELETE {
            return match session {
                Some(id) if self.access(id, namespace, true) => empty(StatusCode::OK),
                Some(_) => empty(StatusCode::NOT_FOUND),
                None => empty(StatusCode::BAD_REQUEST),
            };
        }
        if parts.method == Method::GET && protocol == STATEFUL {
            return session.map_or_else(
                || empty(StatusCode::BAD_REQUEST),
                |id| self.events(id, namespace),
            );
        }
        if parts.method != Method::POST {
            return empty(StatusCode::METHOD_NOT_ALLOWED);
        }
        if let Some(id) = session
            && !self.access(id, namespace, false)
        {
            return empty(StatusCode::NOT_FOUND);
        }
        if !parts
            .headers
            .get(header::CONTENT_TYPE)
            .is_some_and(|value| {
                value
                    .to_str()
                    .is_ok_and(|value| value.split(';').next() == Some("application/json"))
            })
        {
            return empty(StatusCode::UNSUPPORTED_MEDIA_TYPE);
        }
        let Ok(Ok(body)) = tokio::time::timeout(
            Duration::from_secs(30),
            Limited::new(body, BODY_LIMIT).collect(),
        )
        .await
        else {
            return empty(StatusCode::BAD_REQUEST);
        };
        let message: Value = match serde_json::from_slice(&body.to_bytes()) {
            Ok(message) => message,
            Err(_) => return error(StatusCode::BAD_REQUEST, &Value::Null, -32700, "Parse error"),
        };
        let id = message.get("id");
        let invalid_id = id.is_some_and(|id| !id.is_number() && !id.is_string());
        let Some(method) = message["method"]
            .as_str()
            .filter(|_| message["jsonrpc"] == "2.0" && !invalid_id)
        else {
            return error(
                StatusCode::BAD_REQUEST,
                &Value::Null,
                -32600,
                "Invalid Request",
            );
        };
        if method == "initialize"
            && session.is_none()
            && let Some(id) = id
        {
            let protocol = match message["params"]["protocolVersion"].as_str() {
                Some(STATELESS) => STATELESS,
                _ => STATEFUL,
            };
            let headers = if protocol == STATEFUL {
                let Some(id) = self.initialize(namespace) else {
                    return empty(StatusCode::TOO_MANY_REQUESTS);
                };
                vec![(SESSION_ID, id)]
            } else {
                Vec::new()
            };
            return json_response(
                StatusCode::OK,
                &json!({
                    "jsonrpc": "2.0", "id": id,
                    "result": {
                        "protocolVersion": protocol,
                        "capabilities": {"logging": {}, "tools": {"listChanged": true}, "completions": {}},
                        "serverInfo": {"name": "tern", "version": tern_server_store::baseline::SERVER_VERSION}
                    }
                }),
                &headers,
            );
        }
        if protocol == STATEFUL && session.is_none() {
            return empty(StatusCode::BAD_REQUEST);
        }
        let Some(id) = id else {
            return empty(StatusCode::ACCEPTED);
        };
        let result = match method {
            "ping" | "logging/setLevel" => Ok(json!({})),
            "completion/complete" => Ok(json!({"completion": {"values": []}})),
            "tools/list" | "tools/call" => {
                dispatch(method.to_owned(), message["params"].clone()).await
            }
            _ => Err((-32601, "Method not found".to_owned())),
        };
        match result {
            Ok(result) => json_response(
                StatusCode::OK,
                &json!({
                    "jsonrpc": "2.0", "id": id, "result": result,
                }),
                &[],
            ),
            Err((code, message)) => error(StatusCode::OK, id, code, &message),
        }
    }
}

fn error(status: StatusCode, id: &Value, code: i32, message: &str) -> Response<Body> {
    json_response(
        status,
        &json!({
            "jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message},
        }),
        &[],
    )
}

#[cfg(test)]
mod tests {
    use super::Transport;

    #[test]
    fn transport_ids_are_bound_to_the_credential_namespace() {
        let transport = Transport::default();
        let id = transport.initialize("first").unwrap();
        assert!(!transport.access(&id, "second", true));
        assert!(transport.access(&id, "first", false));
        assert!(transport.access(&id, "first", true));
        assert!(!transport.access(&id, "first", false));
    }
}
