//! A connection that stays for its last calls once the window lets go of its server.

use futures_util::SinkExt as _;
use serde_json::{Value, json};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;

use super::*;

/// How long something that must come may take, which only stops a test that hangs.
const PATIENCE: Duration = Duration::from_secs(60);

/// The server's end of a connection.
struct Server(WebSocketStream<TcpStream>);

impl Server {
    async fn accept(listener: &TcpListener) -> Self {
        let (stream, _) = listener.accept().await.unwrap();
        Self(tokio_tungstenite::accept_async(stream).await.unwrap())
    }

    /// The next message but a ping, or `None` as the connection ends.
    async fn hear(&mut self) -> Option<Value> {
        loop {
            let frame = tokio::time::timeout(PATIENCE, self.0.next()).await.unwrap();
            let Some(Ok(Message::Text(text))) = frame else {
                return None;
            };
            let message: Value = serde_json::from_str(&text).unwrap();
            if message["_tag"] != "Ping" {
                return Some(message);
            }
        }
    }

    /// The id of the next request for `tag`.
    async fn asked(&mut self, tag: &str) -> Value {
        loop {
            let message = self.hear().await.unwrap();
            if message["tag"] == tag {
                return message["id"].clone();
            }
        }
    }

    async fn answer(&mut self, id: &Value) {
        let exit = json!({ "_tag": "Success", "value": "done" });
        let exit = json!({ "_tag": "Exit", "requestId": id, "exit": exit });
        self.0.send(Message::text(exit.to_string())).await.unwrap();
    }
}

async fn listen() -> (TcpListener, Endpoint) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = Endpoint {
        origin: format!("ws://{}", listener.local_addr().unwrap()),
        bearer_token: "fake".into(),
    };
    (listener, endpoint)
}

fn start(
    endpoint: Endpoint,
    route: watch::Receiver<Route>,
) -> (Backend, mpsc::UnboundedReceiver<Event>) {
    let (to, events) = mpsc::unbounded_channel();
    let presence = watch::channel(Presence::new(true, true, Instant::now())).1;
    let backend = Backend::start(endpoint, || route, presence, Sink::new(&to, |event| event));
    (backend.unwrap(), events)
}

#[tokio::test]
async fn a_call_to_the_end_goes_on_after_the_window_let_go() {
    let (listener, endpoint) = listen().await;
    let (backend, events) = start(endpoint, Route::direct());
    let mut server = Server::accept(&listener).await;
    let list = backend.call::<_, Value>("list", json!({}));
    let write = backend.call_to_end::<_, Value>("write", json!({}));
    let id = server.asked("write").await;

    let finishing = backend.finish();
    drop(events);
    // What else was asked, and is asked now, ends as with the connection.
    assert!(!matches!(list.await, Ok(Ok(_))));
    assert!(!matches!(
        backend.call::<_, Value>("late", json!({})).await,
        Ok(Ok(_))
    ));
    server.answer(&id).await;
    assert_eq!(write.await, Ok(json!("done")));

    let behind = finishing
        .backend()
        .call_to_end::<_, Value>("behind", json!({}));
    let id = server.asked("behind").await;
    server.answer(&id).await;
    assert_eq!(behind.await, Ok(json!("done")));

    // It ends with the last of it, for all that hold a handle.
    let unanswered = backend.call_to_end::<_, Value>("unanswered", json!({}));
    server.asked("unanswered").await;
    drop(finishing);
    assert_eq!(unanswered.await, Err(RpcError::Interrupted));
    let ended = tokio::time::timeout(PATIENCE, backend.requests.closed());
    ended.await.unwrap();
    assert_eq!(server.hear().await, None);
}

#[tokio::test]
async fn a_call_that_waited_for_a_connection_is_all_that_goes_over_it() {
    let (listener, endpoint) = listen().await;
    let (route, routed) = watch::channel(Route::Deciding);
    let (backend, events) = start(endpoint, routed);
    let _list = backend.call::<_, Value>("list", json!({}));
    let write = backend.call_to_end::<_, Value>("write", json!({}));
    let _finishing = backend.finish();
    drop(events);
    route.send_replace(Route::Direct);
    let mut server = Server::accept(&listener).await;
    // No list of threads and nothing else comes before it.
    let first = server.hear().await.unwrap();
    assert_eq!(first["tag"], "write");
    server.answer(&first["id"]).await;
    assert_eq!(write.await, Ok(json!("done")));
}
