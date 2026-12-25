use serde_json::{Value, json};

use super::*;
use crate::workflows::tests::{Server, config, connected};

fn snapshot(sequence: u64) -> Value {
    json!({"kind": "snapshot", "sequence": sequence, "graphs": []})
}

async fn next(stream: &mut CoordinationStream) -> CoordinationEvent {
    let next = tokio::time::timeout(Duration::from_secs(5), stream.next());
    next.await.unwrap()
}

/// The first the server hears is the stream, asked for by `ask`.
async fn follows(
    ask: impl FnOnce(&mut CoordinationStream),
    stream: &mut CoordinationStream,
    server: &mut Server,
) -> Value {
    ask(stream);
    server.asked(SUBSCRIBE).await
}

#[tokio::test]
async fn only_a_server_that_has_it_is_asked_and_only_once() {
    let (connection, mut server) = connected().await;
    let mut stream = CoordinationStream::default();
    stream.follow(&connection);
    stream.start(&connection, &config(&["workflows"]));
    let config = config(&["coordination"]);
    let ask = |stream: &mut CoordinationStream| {
        stream.start(&connection, &config);
        stream.start(&connection, &config);
    };
    let id = follows(ask, &mut stream, &mut server).await;
    server.chunk(&id, snapshot(3)).await;
    assert!(matches!(
        next(&mut stream).await,
        CoordinationEvent::Item(CoordinationItem::Snapshot { sequence: 3, .. })
    ));
    let again = follows(
        |stream| stream.follow(&connection),
        &mut stream,
        &mut server,
    )
    .await;
    assert_ne!(again, id);
}

#[tokio::test]
async fn a_change_it_cannot_read_ends_the_stream_until_it_is_asked_for_again() {
    let (connection, mut server) = connected().await;
    let mut stream = CoordinationStream::default();
    let config = config(&["coordination"]);
    let ask = |stream: &mut CoordinationStream| stream.start(&connection, &config);
    let id = follows(ask, &mut stream, &mut server).await;
    server.chunk(&id, json!({"kind": "graph.updated"})).await;
    assert!(matches!(
        next(&mut stream).await,
        CoordinationEvent::Failed(RpcError::Decode(_))
    ));
    // What came after it would be of no use.
    assert_eq!(server.heard().await["_tag"], "Interrupt");

    let again = follows(
        |stream| stream.follow(&connection),
        &mut stream,
        &mut server,
    )
    .await;
    let refusal = json!({"_tag": "CoordinationReadError", "message": "Try again."});
    let cause = json!([{"_tag": "Fail", "error": refusal}]);
    server
        .exit(&again, json!({"_tag": "Failure", "cause": cause}))
        .await;
    assert!(matches!(
        next(&mut stream).await,
        CoordinationEvent::Failed(RpcError::Failed(error)) if error == refusal
    ));
}
