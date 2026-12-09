use std::sync::Arc;

use bytes::Bytes;
use http_body_util::Full;
use hyper::{HeaderMap, Method, Request, Response, StatusCode, Uri, body::Incoming};
use hyper_util::rt::TokioIo;
use serde_json::Value;
use tokio::{net::TcpListener, task::JoinHandle};

pub(super) struct Fake {
    pub origin: String,
    task: JoinHandle<()>,
}

impl Fake {
    pub async fn start(
        handler: impl Fn(&str, Method, Uri, HeaderMap, Value) -> (StatusCode, Bytes)
        + Send
        + Sync
        + 'static,
    ) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let task = tokio::spawn({
            let origin = origin.clone();
            let handler = Arc::new(handler);
            async move {
                while let Ok((stream, _)) = listener.accept().await {
                    let handler = handler.clone();
                    let origin = origin.clone();
                    tokio::spawn(async move {
                        let service = hyper::service::service_fn(|request: Request<Incoming>| {
                            let handler = handler.clone();
                            let origin = origin.clone();
                            async move {
                                let (parts, body) = request.into_parts();
                                let body = crate::hub::body_bytes(body, 1024 * 1024).await.unwrap();
                                let value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                                let (status, data) =
                                    handler(&origin, parts.method, parts.uri, parts.headers, value);
                                Ok::<_, std::convert::Infallible>(
                                    Response::builder()
                                        .status(status)
                                        .body(Full::new(data))
                                        .unwrap(),
                                )
                            }
                        });
                        let _ = hyper::server::conn::http1::Builder::new()
                            .serve_connection(TokioIo::new(stream), service)
                            .await;
                    });
                }
            }
        });
        Self { origin, task }
    }
}

impl Drop for Fake {
    fn drop(&mut self) {
        self.task.abort();
    }
}

pub(super) fn json_response(value: Value) -> (StatusCode, Bytes) {
    (StatusCode::OK, Bytes::from(value.to_string()))
}
