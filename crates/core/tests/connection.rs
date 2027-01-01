//! Drives a `Connection` against an in-process WebSocket server that plays
//! the server's side of the RPC envelope.

#![expect(
    clippy::result_large_err,
    reason = "tungstenite's handshake callback fixes the error type"
)]

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tern_core::{ConnectError, Connection, Endpoint, RpcError};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::http::StatusCode;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// How long a frame that must come may take, which only stops a test that hangs.
const PATIENCE: Duration = Duration::from_secs(60);

/// What the client asked for when it opened the socket.
#[derive(Debug)]
struct Upgrade {
    path_and_query: String,
    authorization: Option<String>,
}

struct Server {
    socket: WebSocketStream<TcpStream>,
    upgrade: Upgrade,
}

impl Server {
    /// The next RPC message from the client, skipping its heartbeat.
    async fn receive(&mut self) -> TestResult<Value> {
        loop {
            let frame = tokio::time::timeout(PATIENCE, self.socket.next())
                .await
                .map_err(|_| "timed out waiting for a client frame")?
                .ok_or("the client closed the socket before sending a message")??;
            if let Message::Text(text) = frame {
                let message: Value = serde_json::from_str(text.as_str())?;
                if message["_tag"] != "Ping" {
                    return Ok(message);
                }
            }
        }
    }

    async fn send(&mut self, message: Value) -> TestResult {
        self.socket.send(Message::text(message.to_string())).await?;
        Ok(())
    }
}

/// Starts a server and connects a client to it.
async fn connected() -> TestResult<(Connection, Server)> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let endpoint = Endpoint {
        origin: format!("ws://{}", listener.local_addr()?),
        bearer_token: "secret".into(),
    };
    let accept = tokio::spawn(async move {
        let (stream, _) = listener.accept().await?;
        let (seen, upgrade) = oneshot::channel();
        let socket =
            tokio_tungstenite::accept_hdr_async(stream, |request: &Request, response: Response| {
                let _ = seen.send(Upgrade {
                    path_and_query: request
                        .uri()
                        .path_and_query()
                        .ok_or_else(|| ErrorResponse::new(Some("missing RPC path".into())))?
                        .to_string(),
                    authorization: request
                        .headers()
                        .get("authorization")
                        .map(|value| value.to_str().map(str::to_owned))
                        .transpose()
                        .map_err(|_| {
                            ErrorResponse::new(Some("invalid authorization header".into()))
                        })?,
                });
                Ok(response)
            })
            .await?;
        TestResult::Ok(Server {
            socket,
            upgrade: upgrade.await?,
        })
    });
    let connection = Connection::connect(&endpoint).await?;
    Ok((connection, accept.await??))
}

#[tokio::test]
async fn the_upgrade_names_the_protocol_and_carries_the_token() -> TestResult {
    let (_connection, server) = connected().await?;
    assert_eq!(server.upgrade.path_and_query, "/ws?orchestrationProtocol=2");
    assert_eq!(
        server.upgrade.authorization.as_deref(),
        Some("Bearer secret")
    );
    Ok(())
}

#[tokio::test]
async fn a_refused_upgrade_reports_the_status_and_body() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = Endpoint {
        origin: format!("ws://{}", listener.local_addr().unwrap()),
        bearer_token: "wrong".into(),
    };
    tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let refuse = |_: &Request, _: Response| -> Result<Response, ErrorResponse> {
            let mut response = ErrorResponse::new(Some(r#"{"code":"auth_invalid"}"#.into()));
            *response.status_mut() = StatusCode::UNAUTHORIZED;
            Err(response)
        };
        let _ = tokio_tungstenite::accept_hdr_async(stream, refuse).await;
    });

    match Connection::connect(&endpoint).await {
        Err(ConnectError::Refused { status: 401, body }) => {
            assert_eq!(body, r#"{"code":"auth_invalid"}"#)
        }
        other => panic!("expected a refusal, got {other:?}"),
    }
}

#[tokio::test]
async fn a_call_resolves_with_the_value_of_its_exit() -> TestResult {
    let (connection, mut server) = connected().await?;
    let call = tokio::spawn(async move {
        connection
            .call::<Value>(
                "orchestration.dispatchCommand",
                json!({ "type": "thread.stop" }),
            )
            .await
    });

    let request = server.receive().await?;
    assert_eq!(
        request,
        json!({
            "_tag": "Request",
            "id": 1,
            "tag": "orchestration.dispatchCommand",
            "payload": { "type": "thread.stop" },
            "headers": [],
        }),
    );
    server
		.send(json!({ "_tag": "Exit", "requestId": 1, "exit": { "_tag": "Success", "value": { "sequence": 7 } } }))
		.await?;

    assert_eq!(call.await.unwrap(), Ok(json!({ "sequence": 7 })));
    Ok(())
}

#[tokio::test]
async fn a_failed_exit_becomes_the_declared_error() -> TestResult {
    let (connection, mut server) = connected().await?;
    let call = tokio::spawn(async move { connection.call::<Value>("anything", json!({})).await });

    let id = server.receive().await?["id"].clone();
    let error = json!({ "_tag": "EnvironmentAuthorizationError", "requiredScope": "orchestration:operate" });
    server
		.send(json!({
			"_tag": "Exit",
			"requestId": id,
			"exit": { "_tag": "Failure", "cause": [{ "_tag": "Interrupt", "fiberId": null }, { "_tag": "Fail", "error": error }] },
		}))
		.await?;

    assert_eq!(call.await.unwrap(), Err(RpcError::Failed(error)));
    Ok(())
}

#[tokio::test]
async fn a_stream_acks_each_chunk_and_ends_with_its_exit() -> TestResult {
    let (connection, mut server) = connected().await?;
    let mut stream = connection
        .subscribe::<Value>("orchestration.subscribeShell", json!({}))
        .unwrap();
    let id = server.receive().await?["id"].clone();

    // One frame may carry several messages, and one chunk several items.
    server
        .send(json!([
            { "_tag": "Chunk", "requestId": id, "values": [{ "n": 1 }, { "n": 2 }] },
            { "_tag": "Chunk", "requestId": id, "values": [{ "n": 3 }] },
        ]))
        .await?;
    for n in 1..=3 {
        assert_eq!(stream.next().await, Some(Ok(json!({ "n": n }))));
    }
    for _ in 0..2 {
        assert_eq!(
            server.receive().await?,
            json!({ "_tag": "Ack", "requestId": id })
        );
    }

    server
		.send(json!({ "_tag": "Exit", "requestId": id, "exit": { "_tag": "Success", "value": null } }))
		.await?;
    assert_eq!(stream.next().await, None);
    assert_eq!(stream.next().await, None);
    Ok(())
}

#[tokio::test]
async fn dropping_a_subscription_interrupts_the_stream() -> TestResult {
    let (connection, mut server) = connected().await?;
    let stream = connection
        .subscribe::<Value>("orchestration.subscribeShell", json!({}))
        .unwrap();
    let id = server.receive().await?["id"].clone();

    drop(stream);
    assert_eq!(
        server.receive().await?,
        json!({ "_tag": "Interrupt", "requestId": id })
    );

    // A chunk already on its way is neither delivered nor acked.
    server
        .send(json!({ "_tag": "Chunk", "requestId": id, "values": [{ "late": true }] }))
        .await?;
    let call = tokio::spawn(async move { connection.call::<Value>("next", json!({})).await });
    assert_eq!(server.receive().await?["tag"], "next");
    drop(call);
    Ok(())
}

#[tokio::test]
async fn requests_in_flight_fail_when_the_socket_closes() -> TestResult {
    let (connection, mut server) = connected().await?;
    let mut stream = connection
        .subscribe::<Value>("orchestration.subscribeShell", json!({}))
        .unwrap();
    let pending_call = {
        let connection = connection.clone();
        tokio::spawn(async move { connection.call::<Value>("slow", json!({})).await })
    };
    server.receive().await?;
    server.receive().await?;

    drop(server);

    assert!(matches!(
        stream.next().await,
        Some(Err(RpcError::Closed(_)))
    ));
    assert_eq!(stream.next().await, None);
    assert!(matches!(
        pending_call.await.unwrap(),
        Err(RpcError::Closed(_))
    ));
    // The connection stays closed for later requests.
    assert!(matches!(
        connection.call::<Value>("after", json!({})).await,
        Err(RpcError::Closed(_))
    ));
    Ok(())
}

#[tokio::test]
async fn an_item_of_the_wrong_shape_is_an_error_but_not_the_end() -> TestResult {
    let (connection, mut server) = connected().await?;
    let mut stream = connection.subscribe::<u32>("numbers", json!({})).unwrap();
    let id = server.receive().await?["id"].clone();

    server
        .send(json!({ "_tag": "Chunk", "requestId": id, "values": ["one", 2] }))
        .await?;

    assert!(matches!(
        stream.next().await,
        Some(Err(RpcError::Decode(_)))
    ));
    assert_eq!(stream.next().await, Some(Ok(2)));
    Ok(())
}

#[tokio::test]
async fn dropping_a_stream_the_server_ended_sends_nothing() -> TestResult {
    let (connection, mut server) = connected().await?;
    let stream = connection
        .subscribe::<Value>("orchestration.subscribeShell", json!({}))
        .unwrap();
    let id = server.receive().await?["id"].clone();
    server
        .send(json!({ "_tag": "Exit", "requestId": id, "exit": { "_tag": "Success", "value": null } }))
        .await?;

    // The exit and the next request travel in order, so the request arriving
    // shows the client has handled the exit before the drop.
    let ready = {
        let connection = connection.clone();
        tokio::spawn(async move { connection.call::<Value>("ready", json!({})).await })
    };
    let ready_id = server.receive().await?["id"].clone();
    server
        .send(json!({ "_tag": "Exit", "requestId": ready_id, "exit": { "_tag": "Success", "value": null } }))
        .await?;
    ready.await.unwrap().unwrap();

    drop(stream);
    let call = tokio::spawn(async move { connection.call::<Value>("next", json!({})).await });
    assert_eq!(server.receive().await?["tag"], "next");
    drop(call);
    Ok(())
}

#[tokio::test]
async fn a_paced_stream_acks_a_chunk_once_it_is_read() -> TestResult {
    let (connection, mut server) = connected().await?;
    let mut stream = connection
        .subscribe_paced::<Value>("terminal.attach", json!({}))
        .unwrap();
    let id = server.receive().await?["id"].clone();

    server
        .send(json!([
            { "_tag": "Chunk", "requestId": id, "values": [{ "n": 1 }, { "n": 2 }] },
            { "_tag": "Chunk", "requestId": id, "values": [{ "n": 3 }] },
        ]))
        .await?;
    assert_eq!(stream.next().await, Some(Ok(json!({ "n": 1 }))));
    assert_eq!(stream.next().await, Some(Ok(json!({ "n": 2 }))));
    // Asking past the first chunk confirms it, and only it.
    assert_eq!(stream.next().await, Some(Ok(json!({ "n": 3 }))));
    assert_eq!(
        server.receive().await?,
        json!({ "_tag": "Ack", "requestId": id })
    );
    // A reader that stops asking leaves the last chunk unconfirmed, so
    // the next message the server hears is the next request.
    let call = tokio::spawn(async move { connection.call::<Value>("next", json!({})).await });
    assert_eq!(server.receive().await?["tag"], "next");
    drop(call);
    drop(stream);
    Ok(())
}

#[tokio::test]
async fn a_connection_that_finishes_goes_on_with_its_last_calls_alone() -> TestResult {
    let (connection, mut server) = connected().await?;
    let mut stream = connection.subscribe::<Value>("rows", json!({}))?;
    let other = connection.clone();
    let list = tokio::spawn(async move { other.call::<Value>("list", json!({})).await });
    let other = connection.clone();
    let write = tokio::spawn(async move { other.call_to_end::<Value>("write", json!({})).await });
    let mut asked = std::collections::HashMap::new();
    for _ in 0..3 {
        let request = server.receive().await?;
        asked.insert(request["tag"].to_string(), request["id"].clone());
    }

    connection.finish();
    assert!(matches!(
        stream.next().await,
        Some(Err(RpcError::Closed(_)))
    ));
    assert!(matches!(list.await?, Err(RpcError::Closed(_))));
    // The server stops what nobody waits for.
    for _ in 0..2 {
        let stopped = server.receive().await?;
        assert_eq!(stopped["_tag"], "Interrupt");
        assert_ne!(stopped["requestId"], asked[r#""write""#]);
    }
    let late = connection.call::<Value>("list", json!({})).await;
    assert!(matches!(late, Err(RpcError::Closed(_))));

    let written = |id: &Value| {
        json!({ "_tag": "Exit", "requestId": id,
                "exit": { "_tag": "Success", "value": "written" } })
    };
    server.send(written(&asked[r#""write""#])).await?;
    assert_eq!(write.await??, json!("written"));
    // One more, as for what was typed behind the first.
    let next = tokio::spawn(async move { connection.call_to_end::<Value>("write", 2).await });
    let request = server.receive().await?;
    assert_eq!(request["payload"], 2);
    server.send(written(&request["id"])).await?;
    assert_eq!(next.await??, json!("written"));
    Ok(())
}
