use futures_util::SinkExt as _;
use serde_json::{Value, json};
use tokio::io::DuplexStream;
use tokio_tungstenite::{WebSocketStream, tungstenite::protocol::Role};

use super::*;

/// The server's side of a connection.
pub(crate) struct Server(WebSocketStream<DuplexStream>);

impl Server {
    /// The client's next message that is no heartbeat and no ack.
    pub(crate) async fn heard(&mut self) -> Value {
        loop {
            let frame = tokio::time::timeout(Duration::from_secs(5), self.0.next());
            let text = frame.await.unwrap().unwrap().unwrap().into_text().unwrap();
            let message: Value = serde_json::from_str(&text).unwrap();
            if message["_tag"] != "Ping" && message["_tag"] != "Ack" {
                return message;
            }
        }
    }

    /// The id of the client's next request, which is for `method`.
    pub(crate) async fn asked(&mut self, method: &str) -> Value {
        let request = self.heard().await;
        assert_eq!(request["tag"], method, "{request}");
        request["id"].clone()
    }

    async fn send(&mut self, message: Value) {
        self.0.send(message.to_string().into()).await.unwrap();
    }

    pub(crate) async fn chunk(&mut self, id: &Value, value: Value) {
        self.send(json!({"_tag": "Chunk", "requestId": id, "values": [value]}))
            .await;
    }

    pub(crate) async fn exit(&mut self, id: &Value, exit: Value) {
        self.send(json!({"_tag": "Exit", "requestId": id, "exit": exit}))
            .await;
    }
}

pub(crate) async fn connected() -> (Connection, Server) {
    let (client, server) = tokio::io::duplex(1 << 16);
    let client = WebSocketStream::from_raw_socket(client, Role::Client, None).await;
    let server = WebSocketStream::from_raw_socket(server, Role::Server, None).await;
    (Connection::from_socket(client), Server(server))
}

/// What a server says of itself that `can` do these.
pub(crate) fn config(can: &[&str]) -> ServerConfig {
    let can: serde_json::Map<String, Value> =
        can.iter().map(|can| ((*can).into(), true.into())).collect();
    let environment = json!({"environmentId": "home", "capabilities": can});
    serde_json::from_value(json!({"providers": [], "environment": environment})).unwrap()
}

fn runs(revision: u64) -> Value {
    json!({"revision": revision, "workflows": [], "runs": [], "questions": []})
}

fn detail(run: &str, status: &str) -> Value {
    json!({
        "revision": 1,
        "run": {
            "runId": run, "workflow": "second-opinion", "version": 1, "title": "A question",
            "status": status, "currentSteps": [], "pauses": 0, "retired": false,
            "startedAt": "2026-12-23T00:00:00.000Z", "updatedAt": "2026-12-23T00:00:00.000Z",
        },
        "steps": [],
    })
}

fn run(id: &str) -> WorkflowRunId {
    WorkflowRunId(id.into())
}

async fn next(streams: &mut WorkflowStreams) -> WorkflowEvent {
    tokio::time::timeout(Duration::from_secs(5), streams.next())
        .await
        .unwrap()
}

/// Whether the streams stay quiet once everything sent so far has arrived.
async fn quiet(streams: &mut WorkflowStreams, connection: &Connection, server: &mut Server) {
    let probe = connection.call::<Value>("probe", json!({}));
    tokio::pin!(probe);
    let answered = async {
        let id = server.asked("probe").await;
        server
            .exit(&id, json!({"_tag": "Success", "value": null}))
            .await;
        std::future::pending::<()>().await;
    };
    tokio::select! {
        biased;
        event = streams.next() => panic!("unexpected {event:?}"),
        answer = &mut probe => assert_eq!(answer, Ok(Value::Null)),
        () = answered => {}
    }
}

#[tokio::test]
async fn nothing_is_followed_until_the_server_says_it_has_workflows() {
    let (connection, mut server) = connected().await;
    let mut streams = WorkflowStreams::default();
    streams.open(&connection, Some(&run("run-1")));
    streams.follow(&connection);
    // The probe is the first the server hears.
    quiet(&mut streams, &connection, &mut server).await;
    streams.start(&connection, &config(&[]), Some(&run("run-1")));
    quiet(&mut streams, &connection, &mut server).await;

    streams.start(&connection, &config(&["workflows"]), Some(&run("run-1")));
    let list = server.asked(SUBSCRIBE_WORKFLOWS).await;
    let open = server.heard().await;
    assert_eq!(open["tag"], SUBSCRIBE_WORKFLOW_RUN);
    assert_eq!(open["payload"], json!({"runId": "run-1"}));
    server.chunk(&list, runs(3)).await;
    assert!(matches!(next(&mut streams).await, WorkflowEvent::Runs(runs) if runs.revision == 3));
    // The config again asks for nothing again.
    streams.start(&connection, &config(&["workflows"]), Some(&run("run-1")));
    quiet(&mut streams, &connection, &mut server).await;
}

#[tokio::test]
async fn opening_another_run_ends_the_stream_of_the_last() {
    let (connection, mut server) = connected().await;
    let mut streams = WorkflowStreams::default();
    streams.start(&connection, &config(&["workflows"]), Some(&run("run-1")));
    server.asked(SUBSCRIBE_WORKFLOWS).await;
    let first = server.asked(SUBSCRIBE_WORKFLOW_RUN).await;

    streams.open(&connection, Some(&run("run-2")));
    let second = server.asked(SUBSCRIBE_WORKFLOW_RUN).await;
    let stopped = server.heard().await;
    assert_eq!(stopped["_tag"], "Interrupt");
    assert_eq!(stopped["requestId"], first);

    // What was still on its way goes nowhere.
    server.chunk(&first, detail("run-1", "running")).await;
    server.chunk(&second, detail("run-2", "running")).await;
    assert!(
        matches!(next(&mut streams).await, WorkflowEvent::Run(detail) if detail.run.run_id == run("run-2"))
    );

    streams.open(&connection, None);
    assert_eq!(server.heard().await["requestId"], second);
}

#[tokio::test]
async fn a_stream_that_fails_says_so_and_one_that_ends_after_its_last_detail_does_not() {
    let (connection, mut server) = connected().await;
    let mut streams = WorkflowStreams::default();
    streams.start(&connection, &config(&["workflows"]), Some(&run("run-1")));
    let list = server.asked(SUBSCRIBE_WORKFLOWS).await;
    let open = server.asked(SUBSCRIBE_WORKFLOW_RUN).await;

    server.chunk(&open, detail("run-1", "completed")).await;
    server
        .exit(&open, json!({"_tag": "Success", "value": null}))
        .await;
    assert!(matches!(next(&mut streams).await, WorkflowEvent::Run(_)));
    quiet(&mut streams, &connection, &mut server).await;

    // Runs it cannot read leave the stream to go on.
    server.chunk(&list, json!({"revision": "later"})).await;
    assert!(matches!(
        next(&mut streams).await,
        WorkflowEvent::RunsFailed(RpcError::Decode(_))
    ));
    server.chunk(&list, runs(4)).await;
    assert!(matches!(next(&mut streams).await, WorkflowEvent::Runs(_)));

    let refusal = json!({
        "_tag": "WorkflowRequestError", "message": "Try again.", "reason": "failed",
    });
    let failure = json!({"_tag": "Failure", "cause": [{"_tag": "Fail", "error": refusal}]});
    server.exit(&list, failure.clone()).await;
    assert!(matches!(
        next(&mut streams).await,
        WorkflowEvent::RunsFailed(RpcError::Failed(error)) if error == refusal
    ));
    streams.follow(&connection);
    server.asked(SUBSCRIBE_WORKFLOWS).await;

    streams.open(&connection, Some(&run("run-2")));
    let open = server.asked(SUBSCRIBE_WORKFLOW_RUN).await;
    server.chunk(&open, detail("run-2", "running")).await;
    server.exit(&open, failure).await;
    assert!(matches!(next(&mut streams).await, WorkflowEvent::Run(_)));
    assert!(matches!(
        next(&mut streams).await,
        WorkflowEvent::RunFailed(id, RpcError::Failed(_)) if id == run("run-2")
    ));

    // One that ends with no detail at all brought nothing to show.
    streams.open(&connection, Some(&run("run-3")));
    let open = server.asked(SUBSCRIBE_WORKFLOW_RUN).await;
    server
        .exit(&open, json!({"_tag": "Success", "value": null}))
        .await;
    assert!(matches!(
        next(&mut streams).await,
        WorkflowEvent::RunFailed(id, RpcError::Interrupted) if id == run("run-3")
    ));
}

#[tokio::test]
async fn a_lost_connection_is_left_to_the_session_to_report() {
    let (connection, mut server) = connected().await;
    let mut streams = WorkflowStreams::default();
    streams.start(&connection, &config(&["workflows"]), Some(&run("run-1")));
    server.asked(SUBSCRIBE_WORKFLOWS).await;
    server.asked(SUBSCRIBE_WORKFLOW_RUN).await;
    let call = connection.call::<Value>("probe", json!({}));
    drop(server);
    tokio::select! {
        biased;
        event = streams.next() => panic!("unexpected {event:?}"),
        answer = call => assert!(matches!(answer, Err(RpcError::Closed(_)))),
    }
}

#[tokio::test]
async fn definitions_and_schedules_are_followed_only_where_the_server_has_them() {
    let (connection, mut server) = connected().await;
    let mut streams = WorkflowStreams::default();
    streams.start(&connection, &config(&["workflows"]), None);
    server.asked(SUBSCRIBE_WORKFLOWS).await;
    streams.follow_definitions(&connection);
    streams.follow_triggers(&connection);
    quiet(&mut streams, &connection, &mut server).await;

    // The server was updated under the connection's config stream.
    let newer = config(&["workflows", "workflowDefinitions"]);
    streams.start(&connection, &newer, None);
    let first = server.asked(SUBSCRIBE_WORKFLOW_DEFINITIONS).await;
    let definitions = json!({"revision": 4, "definitions": []});
    server.chunk(&first, definitions.clone()).await;
    assert!(matches!(
        next(&mut streams).await,
        WorkflowEvent::Definitions(definitions) if definitions.revision == 4
    ));
    let schedules = server.asked(SUBSCRIBE_WORKFLOW_TRIGGERS).await;
    let triggers = json!({"revision": 7, "triggers": [], "timeZone": "Asia/Seoul"});
    server.chunk(&schedules, triggers).await;
    assert!(matches!(
        next(&mut streams).await,
        WorkflowEvent::Triggers(triggers) if triggers.revision == 7
    ));

    // Asked for again, they come from the new stream alone.
    let refusal = json!({
        "_tag": "WorkflowRequestError", "message": "Try again.", "reason": "failed",
    });
    let failure = json!({"_tag": "Failure", "cause": [{"_tag": "Fail", "error": refusal}]});
    streams.follow_definitions(&connection);
    let second = server.asked(SUBSCRIBE_WORKFLOW_DEFINITIONS).await;
    assert_eq!(server.heard().await["requestId"], first);
    server.exit(&second, failure.clone()).await;
    assert!(matches!(
        next(&mut streams).await,
        WorkflowEvent::DefinitionsFailed(RpcError::Failed(error)) if error == refusal
    ));
    streams.follow_triggers(&connection);
    let second = server.asked(SUBSCRIBE_WORKFLOW_TRIGGERS).await;
    assert_eq!(server.heard().await["requestId"], schedules);
    server.exit(&second, failure).await;
    assert!(matches!(
        next(&mut streams).await,
        WorkflowEvent::TriggersFailed(RpcError::Failed(error)) if error == refusal
    ));
    quiet(&mut streams, &connection, &mut server).await;
}
