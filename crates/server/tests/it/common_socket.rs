//! Failure and retry through the socket and startup helpers used by the integration tests.

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::json;
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message;

use crate::common::{TestResult, call, call_stream, connect, open, start_own};

#[tokio::test]
async fn startup_failure_leaves_the_base_available_for_a_retry() -> TestResult {
    let dir = tempfile::tempdir()?;
    let base = dir.path().join("own");
    std::fs::write(&base, b"not a directory")?;
    assert!(start_own(&base).await.is_err());
    std::fs::remove_file(&base)?;

    let (_own, address) = start_own(&base).await?;
    let mut socket = open(&address).await?;
    let exit = call(&mut socket, 1, "server.probe", &json!({})).await?;
    assert_eq!(exit["_tag"], "Success", "{exit}");
    Ok(())
}

#[tokio::test]
async fn a_disconnected_stream_fails_and_a_new_connection_can_retry() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = format!("ws://{}/ws", listener.local_addr()?);
    let reply = json!({"_tag": "Success", "value": null});
    let server = async {
        for disconnect in [true, false] {
            let (peer, _) = listener.accept().await?;
            let mut peer = tokio_tungstenite::accept_async(peer).await?;
            let request = peer.next().await.ok_or("missing stream request")??;
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(request.to_text()?)?["id"],
                "1"
            );
            peer.send(Message::text(
                json!({"_tag": "Chunk", "requestId": "1", "values": ["item"]}).to_string(),
            ))
            .await?;
            let ack = peer
                .next()
                .await
                .ok_or("missing stream acknowledgement")??;
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(ack.to_text()?)?,
                json!({"_tag": "Ack", "requestId": "1"})
            );
            if !disconnect {
                peer.send(Message::text(
                    json!({"_tag": "Exit", "requestId": "1", "exit": reply}).to_string(),
                ))
                .await?;
            }
        }
        TestResult::Ok(())
    };
    let client = async {
        let method = "fixture.stream";
        let mut socket = connect(&address, "fake-token").await?;
        let error = call_stream(&mut socket, 1, method, &json!({}))
            .await
            .err()
            .ok_or("disconnected stream reported success")?;
        assert!(
            error.to_string().contains("fixture.stream request 1"),
            "{error}"
        );
        let mut socket = connect(&address, "fake-token").await?;
        let (items, exit) = call_stream(&mut socket, 1, method, &json!({})).await?;
        assert_eq!(items, [json!("item")]);
        assert_eq!(exit, reply);
        TestResult::Ok(())
    };
    tokio::time::timeout(Duration::from_secs(10), async {
        tokio::try_join!(server, client)
    })
    .await??;
    Ok(())
}
