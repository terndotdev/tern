//! The connection against a scripted agent on an in-memory pipe.

use std::sync::{Arc, Mutex};

use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tern_server_bridge::codec::RpcError;
use tokio::io::AsyncWriteExt;

use super::{AcpError, Connection, Handler};
use crate::testing::FakeAgent;

/// Records what the agent sent, in the order the connection handled it.
#[derive(Default)]
struct Recorder {
    seen: Mutex<Vec<String>>,
    responded: Mutex<Vec<(String, bool)>>,
    terminated: Mutex<Vec<AcpError>>,
}

impl Recorder {
    fn seen(&self) -> Vec<String> {
        self.seen.lock().unwrap().clone()
    }
}

impl Handler for Recorder {
    fn notification(&self, method: String, params: Value) -> BoxFuture<'static, ()> {
        self.seen.lock().unwrap().push(format!("{method} {params}"));
        Box::pin(async {})
    }

    fn request(
        &self,
        _request_id: String,
        method: String,
        _params: Value,
    ) -> BoxFuture<'static, Result<Value, RpcError>> {
        // What the request finds already handled.
        let seen = self.seen.lock().unwrap().len();
        Box::pin(async move { Ok(json!({ "method": method, "seen": seen })) })
    }

    fn responded(&self, request_id: String, written: Result<(), AcpError>) {
        self.responded
            .lock()
            .unwrap()
            .push((request_id, written.is_ok()));
    }

    fn terminated(&self, error: AcpError) -> BoxFuture<'static, ()> {
        self.terminated.lock().unwrap().push(error);
        Box::pin(async {})
    }
}

fn connect() -> (Connection, Arc<Recorder>, FakeAgent) {
    let (agent, reader, writer) = FakeAgent::pipes();
    let recorder = Arc::new(Recorder::default());
    let connection = Connection::spawn(reader, writer, recorder.clone());
    (connection, recorder, agent)
}

#[tokio::test]
async fn requests_count_from_two_to_the_thirtieth_and_errors_name_their_method() {
    let (connection, _, mut agent) = connect();
    let asked = tokio::spawn({
        let connection = connection.clone();
        async move { connection.request("initialize", json!({}), None).await }
    });
    let request = agent.next().await.unwrap();
    assert_eq!(request["id"], 1 << 30);
    agent
        .send(json!({ "jsonrpc": "2.0", "id": request["id"], "result": { "ok": true } }))
        .await
        .unwrap();
    assert_eq!(asked.await.unwrap().unwrap(), json!({ "ok": true }));

    let failed = tokio::spawn({
        let connection = connection.clone();
        async move { connection.request("session/new", json!({}), None).await }
    });
    let request = agent.next().await.unwrap();
    assert_eq!(request["id"], (1 << 30) + 1);
    agent
        .send(json!({
            "jsonrpc": "2.0",
            "id": request["id"],
            "error": { "code": -32000, "message": "Please sign in" },
        }))
        .await
        .unwrap();
    let error = failed.await.unwrap().unwrap_err();
    assert_eq!(error.request_code(), Some(-32000));
    assert_eq!(error.method(), Some("session/new"));
}

#[tokio::test]
async fn a_request_finds_the_notifications_before_it_handled_and_its_answer_acknowledged() {
    let (_connection, recorder, mut agent) = connect();
    agent
        .send(json!({ "jsonrpc": "2.0", "method": "session/update", "params": { "n": 1 } }))
        .await
        .unwrap();
    agent
        .send(json!({ "jsonrpc": "2.0", "method": "session/update", "params": { "n": 2 } }))
        .await
        .unwrap();
    agent
        .send(json!({ "jsonrpc": "2.0", "id": 7, "method": "session/request_permission", "params": {} }))
        .await.unwrap();
    let answer = agent.next().await.unwrap();
    assert_eq!(answer["id"], 7);
    assert_eq!(answer["result"]["seen"], 2);
    assert_eq!(
        recorder.seen(),
        ["session/update {\"n\":1}", "session/update {\"n\":2}"]
    );
    // The acknowledgement follows the write.
    for _ in 0..100 {
        if !recorder.responded.lock().unwrap().is_empty() {
            break;
        }
        tokio::task::yield_now().await;
    }
    assert_eq!(
        *recorder.responded.lock().unwrap(),
        [("$tern:jsonrpc:number:7".to_owned(), true)]
    );
}

#[tokio::test]
async fn the_agents_exit_fails_what_waits_and_is_told_once() {
    let (connection, recorder, mut agent) = connect();
    let waiting = tokio::spawn({
        let connection = connection.clone();
        async move { connection.request("session/prompt", json!({}), None).await }
    });
    agent.next().await.unwrap();
    drop(agent);
    let error = waiting.await.unwrap().unwrap_err();
    assert_eq!(error.tag(), "AcpProcessExitedError");
    connection.closed().await;
    assert_eq!(recorder.terminated.lock().unwrap().len(), 1);
    assert!(
        connection
            .request("session/new", json!({}), None)
            .await
            .is_err()
    );
    assert!(connection.notify("session/cancel", json!({})).is_err());
}

#[tokio::test]
async fn an_agent_whose_input_closed_fails_what_waits_while_its_output_stays_open() {
    let (tern_out, agent_in) = tokio::io::duplex(1 << 16);
    let (_agent_out, tern_in) = tokio::io::duplex(1 << 16);
    drop(agent_in);
    let recorder = Arc::new(Recorder::default());
    let connection = Connection::spawn(tern_in, tern_out, recorder.clone());
    let error = connection
        .request("session/prompt", json!({}), None)
        .await
        .unwrap_err();
    assert_eq!(error.tag(), "AcpTransportError");
    connection.closed().await;
    assert_eq!(recorder.terminated.lock().unwrap().len(), 1);
    assert!(
        connection
            .request("session/new", json!({}), None)
            .await
            .is_err()
    );
}

/// Answers nothing, and notes when its answer is dropped.
struct Unanswering {
    dropped: Arc<std::sync::atomic::AtomicBool>,
}

struct NoteDrop(Arc<std::sync::atomic::AtomicBool>);

impl Drop for NoteDrop {
    fn drop(&mut self) {
        self.0.store(true, std::sync::atomic::Ordering::SeqCst);
    }
}

impl Handler for Unanswering {
    fn notification(&self, _: String, _: Value) -> BoxFuture<'static, ()> {
        Box::pin(async {})
    }

    fn request(
        &self,
        _: String,
        _: String,
        _: Value,
    ) -> BoxFuture<'static, Result<Value, RpcError>> {
        let guard = NoteDrop(self.dropped.clone());
        Box::pin(async move {
            let _guard = guard;
            std::future::pending().await
        })
    }

    fn terminated(&self, _: AcpError) -> BoxFuture<'static, ()> {
        Box::pin(async {})
    }
}

#[tokio::test]
async fn the_agents_exit_stops_the_answers_still_being_worked_out() {
    let (tern_out, _agent_in) = tokio::io::duplex(1 << 16);
    let (mut agent_out, tern_in) = tokio::io::duplex(1 << 16);
    let dropped = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let connection = Connection::spawn(
        tern_in,
        tern_out,
        Arc::new(Unanswering {
            dropped: dropped.clone(),
        }),
    );
    let request =
        json!({ "jsonrpc": "2.0", "id": 1, "method": "session/request_permission", "params": {} });
    agent_out
        .write_all(format!("{request}\n").as_bytes())
        .await
        .unwrap();
    drop(agent_out);
    connection.closed().await;
    for _ in 0..100 {
        if dropped.load(std::sync::atomic::Ordering::SeqCst) {
            break;
        }
        tokio::task::yield_now().await;
    }
    assert!(dropped.load(std::sync::atomic::Ordering::SeqCst));
}
