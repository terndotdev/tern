//! What the generic adapter decides, against the FakeAgent: how a turn settles from the
//! prompt's answer, and what Stop does.

use std::collections::HashMap;
use std::sync::Arc;

use serde_json::{Value, json};
use tern_server_provider::adapter::{Operation, SessionRuntime};
use tern_server_provider::event::SessionEvent;
use tern_server_provider::mcp_sessions::NoMcpSessions;
use tern_server_provider::{AdapterError, Opened};
use tokio::sync::mpsc;

use super::{AcpSessionRuntime, Session, open};
use crate::adapter::instance::LocalInstance;
use crate::adapter::{AcpHost, SelfInvocation};
use crate::testing::FakeAgent;

fn host() -> Arc<AcpHost> {
    Arc::new(AcpHost {
        instance: Arc::new(|_| None),
        environment: HashMap::new(),
        invocation: SelfInvocation::default(),
        mcp: Arc::new(NoMcpSessions),
        resolve_attachment_path: Arc::new(|_| None),
    })
}

fn policy(runtime_mode: &str) -> Value {
    json!({ "cwd": "/work", "runtimeMode": runtime_mode, "interactionMode": "default" })
}

fn selection() -> Value {
    json!({ "instanceId": "local", "model": "default" })
}

struct Harness {
    runtime: AcpSessionRuntime,
    agent: FakeAgent,
    events: mpsc::Receiver<SessionEvent>,
}

impl Harness {
    /// The next event of `kind`, skipping the others.
    async fn next(&mut self, kind: &str) -> Value {
        loop {
            match self.events.recv().await.expect("an event") {
                SessionEvent::Event { event, .. } if event["type"] == kind => return event,
                _ => {}
            }
        }
    }
}

/// A session opened on the FakeAgent, whose session is `s1`.
async fn opened(runtime_mode: &str, initialize: Value) -> Harness {
    let (sink, events) = mpsc::channel(1024);
    let input = json!({
        "providerSessionId": "ps1",
        "threadId": "t1",
        "modelSelection": selection(),
        "runtimePolicy": policy(runtime_mode),
    });
    let state = open::initial_state(&input);
    let instance = LocalInstance {
        command: "/agent".into(),
        args: Vec::new(),
        env: HashMap::new(),
        auth_method_id: None,
        custom_models: Vec::new(),
    };
    let session = Session::new("local", input, instance, host(), sink, state);
    let (mut agent, reader, writer) = FakeAgent::pipes();
    session.lock().test_pipes.push((reader, writer));
    let opening = tokio::spawn({
        let session = session.clone();
        async move { session.open().await }
    });
    let request = agent.expect("initialize").await;
    agent.answer(&request, initialize).await;
    let request = agent.expect("session/new").await;
    agent.answer(&request, json!({ "sessionId": "s1" })).await;
    opening.await.unwrap().expect("the session opens");
    Harness {
        runtime: AcpSessionRuntime {
            session,
            opened: Opened::default(),
        },
        agent,
        events,
    }
}

async fn plain(runtime_mode: &str) -> Harness {
    opened(
        runtime_mode,
        json!({ "protocolVersion": 1, "agentCapabilities": {} }),
    )
    .await
}

fn turn(text: &str, runtime_mode: &str) -> Value {
    json!({
        "threadId": "t1",
        "runId": "r1",
        "rootNodeId": "n1",
        "providerThread": {
            "id": "pt1",
            "nativeThreadRef": { "driver": "acpRegistry", "nativeId": "s1", "strength": "strong" },
            "nativeMetadata": { "itemIdentityVersion": 2 },
        },
        "providerTurnOrdinal": 1,
        "runOrdinal": 1,
        "message": {
            "messageId": "m1",
            "text": text,
            "attachments": [],
            "createdBy": "user",
            "creationSource": "web",
        },
        "modelSelection": selection(),
        "runtimePolicy": policy(runtime_mode),
    })
}

async fn start(harness: &mut Harness, text: &str, runtime_mode: &str) -> (Value, String) {
    harness
        .runtime
        .run(Operation::StartTurn, turn(text, runtime_mode))
        .await
        .expect("the turn starts");
    let running = harness.next("provider_turn.updated").await;
    let prompt = harness.agent.expect("session/prompt").await;
    let id = running["providerTurn"]["id"].as_str().unwrap().to_owned();
    (prompt, id)
}

fn failure_data(error: AdapterError) -> Value {
    match error {
        AdapterError::Failed(failure) => failure.data.expect("data"),
        other => panic!("a failure, not {other:?}"),
    }
}

#[tokio::test]
async fn a_turn_ends_as_the_agent_stopped_it() {
    let mut harness = plain("full-access").await;
    let (prompt, _) = start(&mut harness, "hi", "full-access").await;
    assert_eq!(prompt["params"]["sessionId"], "s1");
    assert_eq!(prompt["params"]["prompt"][0]["type"], "text");
    harness
        .agent
        .answer(&prompt, json!({ "stopReason": "end_turn" }))
        .await;
    let terminal = harness.next("turn.terminal").await;
    assert_eq!(terminal["status"], "completed");
    assert_eq!(terminal["threadDisposition"], "reusable");

    let (prompt, _) = start(&mut harness, "again", "full-access").await;
    harness
        .agent
        .answer(&prompt, json!({ "stopReason": "refusal" }))
        .await;
    let terminal = harness.next("turn.terminal").await;
    assert_eq!(terminal["status"], "failed");
    assert_eq!(terminal["failure"]["code"], "refusal");
}

#[tokio::test]
async fn the_agents_error_fails_the_turn_with_its_message() {
    let mut harness = plain("full-access").await;
    let (prompt, _) = start(&mut harness, "hi", "full-access").await;
    harness
        .agent
        .fail(&prompt, -32000, "Model overloaded")
        .await;
    let terminal = harness.next("turn.terminal").await;
    assert_eq!(terminal["status"], "failed");
    assert_eq!(terminal["failure"]["code"], "-32000");
    assert_eq!(terminal["failure"]["message"], "Model overloaded");
}

#[tokio::test]
async fn a_second_turn_is_refused_while_one_runs() {
    let mut harness = plain("full-access").await;
    start(&mut harness, "hi", "full-access").await;
    let error = harness
        .runtime
        .run(Operation::StartTurn, turn("more", "full-access"))
        .await
        .expect_err("refused");
    let data = failure_data(error);
    assert_eq!(data["_tag"], "ProviderAdapterTurnStartError");
    assert_eq!(data["cause"]["reason"], "previous_turn_active");
}

#[tokio::test]
async fn stop_cancels_the_prompt_and_waits_for_the_turn_to_end() {
    let mut harness = plain("full-access").await;
    let (prompt, provider_turn_id) = start(&mut harness, "hi", "full-access").await;
    let stopping = tokio::spawn({
        let session = harness.runtime.session.clone();
        async move {
            session
                .interrupt_turn(json!({
                    "providerThread": { "id": "pt1" },
                    "providerTurnId": provider_turn_id,
                }))
                .await
        }
    });
    harness.agent.expect("session/cancel").await;
    harness
        .agent
        .answer(&prompt, json!({ "stopReason": "cancelled" }))
        .await;
    stopping.await.unwrap().expect("the turn stopped");
    assert_eq!(harness.next("turn.terminal").await["status"], "interrupted");
}

#[tokio::test(start_paused = true)]
async fn a_busy_agent_gets_the_prompt_again() {
    let mut harness = plain("full-access").await;
    let (prompt, _) = start(&mut harness, "hi", "full-access").await;
    harness
        .agent
        .fail(&prompt, -32000, "Agent is already processing a prompt")
        .await;
    let again = harness.agent.expect("session/prompt").await;
    assert_eq!(again["params"]["prompt"], prompt["params"]["prompt"]);
    harness
        .agent
        .answer(&again, json!({ "stopReason": "end_turn" }))
        .await;
    assert_eq!(harness.next("turn.terminal").await["status"], "completed");
}

#[tokio::test]
async fn instructions_ride_only_on_the_first_prompt() {
    let mut harness = plain("full-access").await;
    let (first, _) = start(&mut harness, "hi", "full-access").await;
    let first_text = first["params"]["prompt"][0]["text"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(first_text != "hi" && first_text.contains("hi"));
    assert_eq!(first["params"]["prompt"].as_array().unwrap().len(), 2);
    harness
        .agent
        .answer(&first, json!({ "stopReason": "end_turn" }))
        .await;
    harness.next("turn.terminal").await;
    let mut input = turn("next", "full-access");
    input["providerTurnOrdinal"] = json!(2);
    harness
        .runtime
        .run(Operation::StartTurn, input)
        .await
        .unwrap();
    let second = harness.agent.expect("session/prompt").await;
    assert_eq!(
        second["params"]["prompt"],
        json!([{ "type": "text", "text": "next" }])
    );
}
