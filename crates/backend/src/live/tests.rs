use super::*;

fn fixture() -> (
    Backend,
    watch::Sender<Option<Advertised>>,
    mpsc::UnboundedReceiver<Request>,
) {
    let (requests, requested) = mpsc::unbounded_channel();
    let (live, sessions) = watch::channel(None);
    let backend = Backend {
        requests,
        sessions,
        stage: watch::Sender::new(Stage::Followed),
        #[cfg(feature = "testing")]
        calls: None,
    };
    (backend, live, requested)
}

fn advertise(live: &watch::Sender<Option<Advertised>>) {
    live.send_replace(Some(Advertised {
        id: Arc::new(()),
        environment: None,
    }));
}

#[tokio::test]
async fn reconnect_interrupts_an_old_call_and_the_replacement_has_a_new_identity() {
    let (backend, live, mut requested) = fixture();
    advertise(&live);
    let old = backend.session().unwrap();
    let call = tokio::spawn({
        let old = old.clone();
        async move { old.call::<_, String>("server.getSettings", ()).await }
    });
    let Some(Request::CallOn(expected, _withheld_reply)) = requested.recv().await else {
        panic!("expected a request tied to the initial socket");
    };
    assert!(Arc::ptr_eq(&expected, &old.advertised.id));

    live.send_replace(None);
    advertise(&live);
    let replacement = backend.session().unwrap();
    assert!(!replacement.same_connection(&old));
    assert!(!old.is_connected());
    assert!(replacement.is_connected());
    assert_eq!(call.await.unwrap(), Err(RpcError::Interrupted));
}

#[tokio::test]
async fn the_same_method_on_two_backends_uses_only_the_selected_backends_queue() {
    let (a, a_live, mut a_requests) = fixture();
    let (b, b_live, mut b_requests) = fixture();
    advertise(&a_live);
    advertise(&b_live);
    let a = a.session().unwrap();
    let b = b.session().unwrap();
    let selected = b.clone();
    let call = tokio::spawn(async move {
        selected
            .call::<_, String>("server.updateSettings", "fixture-model")
            .await
    });
    let Some(Request::CallOn(expected, held_reply)) = b_requests.recv().await else {
        panic!("expected a request on the selected server");
    };
    assert!(Arc::ptr_eq(&expected, &b.advertised.id));
    assert!(!Arc::ptr_eq(&expected, &a.advertised.id));
    assert!(a_requests.try_recv().is_err());
    drop(held_reply);
    assert_eq!(call.await.unwrap(), Err(RpcError::Interrupted));
}

// The connection can send a heartbeat before either the request or its interrupt.
async fn next_rpc(
    server: &mut tokio_tungstenite::WebSocketStream<tokio::io::DuplexStream>,
) -> serde_json::Value {
    loop {
        let frame = server.next().await.unwrap().unwrap().into_text().unwrap();
        let message: serde_json::Value = serde_json::from_str(&frame).unwrap();
        if message["_tag"] != "Ping" {
            return message;
        }
    }
}

async fn exercise_latest(refuse: bool) {
    use futures_util::SinkExt as _;
    use serde_json::{Value, json};
    use tokio_tungstenite::{WebSocketStream, tungstenite::protocol::Role};

    let (backend, live, mut requested) = fixture();
    advertise(&live);
    let session = backend.session().unwrap();
    let method = tern_protocol::thread_resources::SUBSCRIBE;
    let mut updates = session.latest::<_, Value>(method, json!({"threadId": "test-thread"}));
    let Some(Request::CallOn(expected, call)) = requested.recv().await else {
        panic!("expected a stream request tied to the connection");
    };
    assert!(Arc::ptr_eq(&expected, &session.advertised.id));
    let (client, server) = tokio::io::duplex(4096);
    let connection =
        Connection::from_socket(WebSocketStream::from_raw_socket(client, Role::Client, None).await);
    let mut server = WebSocketStream::from_raw_socket(server, Role::Server, None).await;
    call(&connection);
    let request = next_rpc(&mut server).await;
    assert_eq!(request["_tag"], "Request");
    assert_eq!(request["tag"], method);
    if refuse {
        server
            .send(
                json!({
                    "_tag": "Exit", "requestId": request["id"],
                    "exit": {"_tag": "Failure", "cause": [{
                        "_tag": "Die", "defect": format!("Unknown request tag: {method}")
                    }]}
                })
                .to_string()
                .into(),
            )
            .await
            .unwrap();
        assert!(updates.changed().await.is_err());
        assert!(updates.borrow().is_none());
        assert!(session.is_connected());
    } else {
        drop(updates);
        let interrupt = next_rpc(&mut server).await;
        assert_eq!(interrupt["_tag"], "Interrupt");
        assert_eq!(interrupt["requestId"], request["id"]);
    }
}

#[tokio::test]
async fn an_older_server_leaves_latest_unset_without_ending_the_connection() {
    tokio::time::timeout(Duration::from_secs(5), exercise_latest(true))
        .await
        .unwrap();
}

#[tokio::test]
async fn dropping_latest_interrupts_its_stream() {
    tokio::time::timeout(Duration::from_secs(5), exercise_latest(false))
        .await
        .unwrap();
}
