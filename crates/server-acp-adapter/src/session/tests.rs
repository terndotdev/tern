//! What the generic adapter decides, against the FakeAgent: how a turn settles from the
//! prompt's answer, what an approval answers, and what Stop and `/compact` do.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use tern_server_acp_core::flavor::LocalInstance;
use tern_server_acp_core::flavor::{Flavor, Generic};
use tern_server_acp_core::testing::FakeAgent;
use tern_server_provider::adapter::{Operation, SessionRuntime};
use tern_server_provider::event::SessionEvent;
use tern_server_provider::instructions::orchestration::tern_orchestration_instructions;
use tern_server_provider::mcp_sessions::{McpSessionConfig, McpSessions, NoMcpSessions};
use tern_server_provider::{AdapterError, Opened};
use tokio::sync::mpsc;

use super::{AcpSessionRuntime, Session, open};
use crate::{AcpHost, SelfInvocation};

/// How long the agents of the tests go without an answer before it is said.
pub(super) const SILENCE_NOTICE: Duration = Duration::from_secs(2 * 60);

pub(super) fn host() -> Arc<AcpHost> {
    Arc::new(AcpHost {
        instance: Arc::new(|_| None),
        models: Arc::new(|_| Vec::new()),
        environment: Arc::new(HashMap::new),
        invocation: SelfInvocation::default(),
        mcp: Arc::new(NoMcpSessions),
        resolve_attachment_path: Arc::new(|_| None),
        silence_notice: Arc::new(|| SILENCE_NOTICE),
        drivers: Vec::new(),
    })
}

/// Every thread has tern's MCP server.
struct TernMcp;

impl McpSessions for TernMcp {
    fn read(&self, thread_id: &str) -> Option<McpSessionConfig> {
        Some(McpSessionConfig {
            thread_id: thread_id.to_owned(),
            endpoint: "http://127.0.0.1:1/mcp".into(),
            authorization_header: "Bearer token".into(),
            capabilities: Vec::new(),
        })
    }
}

pub(super) fn policy(runtime_mode: &str) -> Value {
    json!({ "cwd": "/work", "runtimeMode": runtime_mode, "interactionMode": "default" })
}

fn selection() -> Value {
    json!({ "instanceId": "local", "model": "default" })
}

pub(super) struct Harness {
    pub runtime: AcpSessionRuntime,
    pub agent: FakeAgent,
    pub events: mpsc::Receiver<SessionEvent>,
}

impl Harness {
    /// The next event of `kind` within [`crate::PATIENCE`], skipping the others. A test that
    /// waits out a longer delay on the paused clock uses [`Harness::next_within`].
    pub(super) async fn next(&mut self, kind: &str) -> Value {
        self.next_within(kind, crate::PATIENCE)
            .await
            .unwrap_or_else(|| panic!("no {kind} event within {:?}", crate::PATIENCE))
    }

    /// The next event of `kind`, skipping the others, or `None` when `limit` passes first.
    pub(super) async fn next_within(&mut self, kind: &str, limit: Duration) -> Option<Value> {
        tokio::time::timeout(limit, async {
            loop {
                let event = self.events.recv().await;
                match event.unwrap_or_else(|| panic!("the session ended before a {kind} event")) {
                    SessionEvent::Event { event, .. } if event["type"] == kind => return event,
                    _ => {}
                }
            }
        })
        .await
        .ok()
    }
}

/// A session opened on the FakeAgent, whose session is `s1`.
async fn opened(runtime_mode: &str, initialize: Value) -> Harness {
    opened_with(runtime_mode, initialize, Arc::new(Generic)).await
}

/// [`opened`], for a driver of `flavor`.
pub(super) async fn opened_with(
    runtime_mode: &str,
    initialize: Value,
    flavor: Arc<dyn Flavor>,
) -> Harness {
    opened_on(runtime_mode, initialize, flavor, host()).await
}

/// [`opened_with`], on `host`.
pub(super) async fn opened_on(
    runtime_mode: &str,
    initialize: Value,
    flavor: Arc<dyn Flavor>,
    host: Arc<AcpHost>,
) -> Harness {
    let input = json!({
        "providerSessionId": "ps1",
        "threadId": "t1",
        "modelSelection": selection(),
        "runtimePolicy": policy(runtime_mode),
    });
    let mut opening = Opening::start(input, flavor, host);
    let request = opening.agent.expect("initialize").await.unwrap();
    opening.agent.answer(&request, initialize).await.unwrap();
    let request = opening.agent.expect("session/new").await.unwrap();
    opening
        .agent
        .answer(&request, json!({ "sessionId": "s1" }))
        .await
        .unwrap();
    opening.opened().await
}

/// A session opening on the FakeAgent, whose handshake the test answers.
pub(super) struct Opening {
    pub agent: FakeAgent,
    session: Arc<Session>,
    events: mpsc::Receiver<SessionEvent>,
    task: tokio::task::JoinHandle<Result<(), tern_server_acp_core::errors::Failure>>,
}

impl Opening {
    /// Opens a session of `input` (`ProviderAdapterV2OpenSessionInput`).
    pub(super) fn start(input: Value, flavor: Arc<dyn Flavor>, host: Arc<AcpHost>) -> Self {
        let (sink, events) = mpsc::channel(1024);
        let state = open::initial_state(&input);
        let instance = LocalInstance {
            command: "/agent".into(),
            args: Vec::new(),
            env: HashMap::new(),
            auth_method_id: None,
            custom_models: Vec::new(),
        };
        let session = Session::new("local", input, instance, host, sink, state, flavor);
        let (agent, reader, writer) = FakeAgent::pipes();
        session.lock().test_pipes.push((reader, writer));
        let task = tokio::spawn({
            let session = session.clone();
            async move { session.open().await }
        });
        Self {
            agent,
            session,
            events,
            task,
        }
    }

    /// Why the session did not open.
    pub(super) async fn failure(self) -> tern_server_acp_core::errors::Failure {
        self.task.await.unwrap().expect_err("the open fails")
    }

    /// The opened session.
    pub(super) async fn opened(self) -> Harness {
        self.task.await.unwrap().expect("the session opens");
        Harness {
            runtime: AcpSessionRuntime {
                session: self.session,
                opened: Opened::default(),
            },
            agent: self.agent,
            events: self.events,
        }
    }
}

async fn plain(runtime_mode: &str) -> Harness {
    opened(
        runtime_mode,
        json!({ "protocolVersion": 1, "agentCapabilities": {} }),
    )
    .await
}

pub(super) fn turn(text: &str, runtime_mode: &str) -> Value {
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

pub(super) async fn start(
    harness: &mut Harness,
    text: &str,
    runtime_mode: &str,
) -> (Value, String) {
    harness
        .runtime
        .run(Operation::StartTurn, turn(text, runtime_mode))
        .await
        .expect("the turn starts");
    let running = harness.next("provider_turn.updated").await;
    let prompt = harness.agent.expect("session/prompt").await.unwrap();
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
        .await
        .unwrap();
    let terminal = harness.next("turn.terminal").await;
    assert_eq!(terminal["status"], "completed");
    assert_eq!(terminal["threadDisposition"], "reusable");

    let (prompt, _) = start(&mut harness, "again", "full-access").await;
    harness
        .agent
        .answer(&prompt, json!({ "stopReason": "refusal" }))
        .await
        .unwrap();
    let terminal = harness.next("turn.terminal").await;
    assert_eq!(terminal["status"], "failed");
    assert_eq!(terminal["failure"]["code"], "refusal");
}

#[tokio::test]
async fn only_a_workflow_step_is_told_to_use_the_agents_own_subagents() {
    for (lineage, native) in [(json!({}), false), (json!({ "workflowStep": true }), true)] {
        let host = Arc::new(AcpHost {
            mcp: Arc::new(TernMcp),
            ..Arc::into_inner(host()).expect("a host of its own")
        });
        let initialize = json!({
            "protocolVersion": 1,
            "agentCapabilities": { "mcpCapabilities": { "http": true } },
        });
        let mut harness = opened_on("full-access", initialize, Arc::new(Generic), host).await;
        let mut input = turn("hi", "full-access");
        input["appThread"] = json!({ "lineage": lineage });
        harness
            .runtime
            .run(Operation::StartTurn, input)
            .await
            .expect("the turn starts");
        let prompt = harness.agent.expect("session/prompt").await.unwrap();
        let text = prompt["params"]["prompt"][0]["text"].as_str().unwrap();
        assert!(text.contains(tern_orchestration_instructions(native).trim()));
    }
}

#[tokio::test]
async fn the_agents_error_fails_the_turn_with_its_message() {
    let mut harness = plain("full-access").await;
    let (prompt, _) = start(&mut harness, "hi", "full-access").await;
    harness
        .agent
        .fail(&prompt, -32000, "Model overloaded")
        .await
        .unwrap();
    let terminal = harness.next("turn.terminal").await;
    assert_eq!(terminal["status"], "failed");
    assert_eq!(terminal["failure"]["code"], "-32000");
    assert_eq!(terminal["failure"]["message"], "Model overloaded");
    assert_eq!(terminal["failure"].get("retryable"), Some(&Value::Null));
}

#[tokio::test]
async fn complete_updates_replace_streamed_text_in_the_projected_turn() {
    let mut harness = plain("full-access").await;
    let (prompt, _) = start(&mut harness, "hi", "full-access").await;
    for (kind, id, text) in [
        ("agent_thought", "reason", "Final reason"),
        ("agent_message", "answer", "Final reply"),
    ] {
        harness
            .agent
            .update(
                "s1",
                json!({
                    "sessionUpdate": format!("{kind}_chunk"), "messageId": id,
                    "content": { "type": "text", "text": "Partial" }
                }),
            )
            .await
            .unwrap();
        harness
            .agent
            .update(
                "s1",
                json!({
                    "sessionUpdate": kind, "messageId": id,
                    "content": [{ "type": "text", "text": text }]
                }),
            )
            .await
            .unwrap();
    }
    harness
        .agent
        .answer(&prompt, json!({ "stopReason": "end_turn" }))
        .await
        .unwrap();
    let mut completed = Vec::new();
    while let Some(SessionEvent::Event { event, .. }) = harness.events.recv().await {
        if event["type"] == "turn.terminal" {
            assert_eq!(event["status"], "completed");
            break;
        }
        if event["type"] == "turn_item.updated" {
            let item = &event["turnItem"];
            if matches!(
                item["type"].as_str(),
                Some("reasoning" | "assistant_message")
            ) && item["status"] == "completed"
            {
                completed.push(item["text"].clone());
            }
        }
    }
    assert_eq!(completed, [json!("Final reason"), json!("Final reply")]);
}

#[tokio::test]
async fn a_second_turn_is_refused_while_one_runs() {
    let mut harness = plain("full-access").await;
    let (_, provider_turn_id) = start(&mut harness, "hi", "full-access").await;
    let mut more = turn("more", "full-access");
    more["runId"] = json!("r2");
    let error = harness
        .runtime
        .run(Operation::StartTurn, more)
        .await
        .expect_err("refused");
    // It names the turn that runs, not the one refused.
    let running = error.running_turn().expect("the running turn");
    assert_eq!(running.provider_turn_id, provider_turn_id);
    assert_eq!(running.run_id, "r1");
    let data = failure_data(error);
    assert_eq!(data["_tag"], "ProviderAdapterTurnStartError");
    assert_eq!(data["cause"]["reason"], "previous_turn_active");
}

#[tokio::test]
async fn an_approval_answers_the_agent_with_the_option_chosen() {
    let mut harness = plain("approval-required").await;
    let (prompt, _) = start(&mut harness, "edit it", "approval-required").await;
    harness
        .agent
        .send(json!({
            "jsonrpc": "2.0",
            "id": 7,
            "method": "session/request_permission",
            "params": {
                "sessionId": "s1",
                "toolCall": { "toolCallId": "c1", "kind": "edit", "title": "Edit a.rs" },
                "options": [
                    { "optionId": "once", "name": "Allow", "kind": "allow_once" },
                    { "optionId": "always", "name": "Always", "kind": "allow_always" },
                    { "optionId": "no", "name": "Reject", "kind": "reject_once" },
                ],
            },
        }))
        .await
        .unwrap();
    let request = harness.next("runtime_request.updated").await;
    assert_eq!(request["runtimeRequest"]["kind"], "file-change");
    assert_eq!(request["runtimeRequest"]["status"], "pending");
    let request_id = request["runtimeRequest"]["id"].as_str().unwrap().to_owned();
    let answered = tokio::spawn({
        let session = harness.runtime.session.clone();
        let request_id = request_id.clone();
        async move {
            session
                .respond(json!({ "requestId": request_id, "decision": "acceptForSession" }))
                .await
        }
    });
    let answer = harness.agent.next().await.unwrap();
    assert_eq!(answer["id"], 7);
    assert_eq!(
        answer["result"],
        json!({ "outcome": { "outcome": "selected", "optionId": "always" } })
    );
    answered
        .await
        .unwrap()
        .expect("the answer reached the agent");
    let error = harness
        .runtime
        .session
        .respond(json!({ "requestId": request_id, "decision": "accept" }))
        .await
        .expect_err("answered once");
    assert_eq!(
        failure_data(error)["cause"]["detail"],
        format!("No pending ACP runtime request {request_id}")
    );
    harness
        .agent
        .answer(&prompt, json!({ "stopReason": "end_turn" }))
        .await
        .unwrap();
    assert_eq!(harness.next("turn.terminal").await["status"], "completed");
}

/// An agent that exits leaves its requests without an answer. As long as the session kept them,
/// no silence of a later turn was the agent's, so its watchdog never stopped one.
#[tokio::test]
async fn a_request_ends_with_the_agent_that_sent_it() {
    let mut harness = plain("approval-required").await;
    start(&mut harness, "edit it", "approval-required").await;
    let request = json!({
        "jsonrpc": "2.0", "id": 7, "method": "session/request_permission",
        "params": {
            "sessionId": "s1", "toolCall": { "toolCallId": "c1", "kind": "edit" },
            "options": [{ "optionId": "once", "name": "Allow", "kind": "allow_once" }],
        },
    });
    harness.agent.send(request).await.unwrap();
    harness.next("runtime_request.updated").await;
    let session = harness.runtime.session.clone();
    assert_eq!(session.lock().open_agent_requests.len(), 1);
    harness.agent = FakeAgent::pipes().0;
    assert_eq!(harness.next("turn.terminal").await["status"], "failed");
    assert!(session.lock().open_agent_requests.is_empty());
}

#[tokio::test]
async fn full_access_approves_without_asking() {
    let mut harness = plain("full-access").await;
    start(&mut harness, "run it", "full-access").await;
    harness
        .agent
        .send(json!({
            "jsonrpc": "2.0",
            "id": 8,
            "method": "session/request_permission",
            "params": {
                "sessionId": "s1",
                "toolCall": { "toolCallId": "c1", "kind": "execute" },
                "options": [
                    { "optionId": "once", "name": "Allow", "kind": "allow_once" },
                    { "optionId": "no", "name": "Reject", "kind": "reject_once" },
                ],
            },
        }))
        .await
        .unwrap();
    let answer = harness.agent.next().await.unwrap();
    assert_eq!(
        answer["result"],
        json!({ "outcome": { "outcome": "selected", "optionId": "once" } })
    );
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
    harness.agent.expect("session/cancel").await.unwrap();
    harness
        .agent
        .answer(&prompt, json!({ "stopReason": "cancelled" }))
        .await
        .unwrap();
    stopping.await.unwrap().expect("the turn stopped");
    assert_eq!(harness.next("turn.terminal").await["status"], "interrupted");
}

/// Runs `steps`, and fails the test when they never end. They run on the paused clock, which moves
/// by itself: [`FakeAgent`] is in memory, with no program whose output Windows would read with a
/// blocking task that holds the clock.
async fn within<T>(steps: impl Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(120), steps)
        .await
        .expect("the test's steps end")
}

/// A Stop on a prompt the agent never ends: the turn's end.
async fn stop_unanswered(harness: &mut Harness) -> Value {
    let (_, provider_turn_id) = start(harness, "hi", "full-access").await;
    within(harness.runtime.session.interrupt_turn(json!({
        "providerThread": { "id": "pt1" },
        "providerTurnId": provider_turn_id,
    })))
    .await
    .expect("a Stop ends the turn whatever the agent does");
    within(harness.agent.expect("session/cancel"))
        .await
        .unwrap();
    assert!(harness.runtime.session.lock().active_turn.is_none());
    harness.next("turn.terminal").await
}

#[tokio::test(start_paused = true)]
async fn a_stop_the_agent_ignores_replaces_it_and_the_next_turn_starts() {
    let initialize = json!({
        "protocolVersion": 1,
        "agentCapabilities": { "loadSession": true },
    });
    let mut harness = opened("full-access", initialize.clone()).await;
    let terminal = stop_unanswered(&mut harness).await;
    assert_eq!(terminal["status"], "interrupted");
    assert_eq!(terminal["threadDisposition"], "reusable");

    let (mut next, reader, writer) = FakeAgent::pipes();
    let session = harness.runtime.session.clone();
    session.lock().test_pipes.push((reader, writer));
    let starting = tokio::spawn(
        harness
            .runtime
            .run(Operation::StartTurn, turn("again", "full-access")),
    );
    within(async {
        let request = next.expect("initialize").await.unwrap();
        next.answer(&request, initialize).await.unwrap();
        let request = next.expect("session/new").await.unwrap();
        next.answer(&request, json!({ "sessionId": "s2" }))
            .await
            .unwrap();
        let request = next.expect("session/load").await.unwrap();
        assert_eq!(request["params"]["sessionId"], "s1");
        next.answer(&request, json!({})).await.unwrap();
        let prompt = next.expect("session/prompt").await.unwrap();
        starting.await.unwrap().expect("the next turn starts");
        next.answer(&prompt, json!({ "stopReason": "end_turn" }))
            .await
            .unwrap();
    })
    .await;
    assert_eq!(harness.next("turn.terminal").await["status"], "completed");
}

#[tokio::test(start_paused = true)]
async fn a_stop_that_loses_a_session_no_agent_can_open_again_breaks_the_thread() {
    let mut harness = plain("full-access").await;
    let terminal = stop_unanswered(&mut harness).await;
    assert_eq!(terminal["status"], "interrupted");
    assert_eq!(terminal["threadDisposition"], "broken");

    // A turn on it all the same says that the session is lost.
    let (_next, reader, writer) = FakeAgent::pipes();
    let session = harness.runtime.session.clone();
    session.lock().test_pipes.push((reader, writer));
    let starting = harness
        .runtime
        .run(Operation::StartTurn, turn("again", "full-access"));
    let error = within(starting).await.expect_err("no session to go on in");
    let data = failure_data(error);
    assert_eq!(data["cause"]["reason"], "session_lost");
}

#[tokio::test(start_paused = true)]
async fn compact_needs_the_agents_compact_command() {
    let mut harness = plain("full-access").await;
    let error = harness
        .runtime
        .run(Operation::CompactThread, turn("anything", "full-access"))
        .await
        .expect_err("refused");
    let data = failure_data(error);
    assert_eq!(data["cause"]["_tag"], "ProviderCompactionUnsupportedError");
    assert_eq!(data["refusedBeforePrompt"], true);

    harness
        .agent
        .update(
            "s1",
            json!({
                "sessionUpdate": "available_commands_update",
                "availableCommands": [{ "name": "compact", "description": "Compact" }],
            }),
        )
        .await
        .unwrap();
    let (prompt, _) = start(&mut harness, "/compact", "full-access").await;
    assert_eq!(prompt["params"]["prompt"][0]["text"], "/compact");
}

#[tokio::test(start_paused = true)]
async fn a_busy_agent_gets_the_prompt_again() {
    let mut harness = plain("full-access").await;
    let (prompt, _) = start(&mut harness, "hi", "full-access").await;
    harness
        .agent
        .fail(&prompt, -32000, "Agent is already processing a prompt")
        .await
        .unwrap();
    let again = harness.agent.expect("session/prompt").await.unwrap();
    assert_eq!(again["params"]["prompt"], prompt["params"]["prompt"]);
    harness
        .agent
        .answer(&again, json!({ "stopReason": "end_turn" }))
        .await
        .unwrap();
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
        .await
        .unwrap();
    harness.next("turn.terminal").await;
    let mut input = turn("next", "full-access");
    input["providerTurnOrdinal"] = json!(2);
    harness
        .runtime
        .run(Operation::StartTurn, input)
        .await
        .unwrap();
    let second = harness.agent.expect("session/prompt").await.unwrap();
    assert_eq!(
        second["params"]["prompt"],
        json!([{ "type": "text", "text": "next" }])
    );
}

#[tokio::test]
async fn omp_free_text_reaches_the_companion_field_in_a_resumed_session() {
    let mut opening = Opening::start(
        super::open_tests::input(Some("s1")),
        Arc::new(Generic),
        host(),
    );
    let initialize = opening.agent.expect("initialize").await.unwrap();
    assert!(initialize["params"]["clientCapabilities"]["elicitation"]["form"].is_object());
    opening
        .agent
        .answer(
            &initialize,
            json!({
                "protocolVersion": 1, "agentCapabilities": { "sessionCapabilities": {"resume":{}} }
            }),
        )
        .await
        .unwrap();
    let resume = opening.agent.expect("session/resume").await.unwrap();
    assert_eq!(resume["params"]["sessionId"], "s1");
    opening.agent.answer(&resume, json!({})).await.unwrap();
    let mut harness = opening.opened().await;
    let (prompt, _) = start(&mut harness, "pick a database", "full-access").await;
    harness
        .agent
        .send(json!({
            "jsonrpc":"2.0", "id":7, "method":"elicitation/create",
            "params":{"mode":"form", "sessionId":"s1", "message":"Database?",
                "requestedSchema":{"type":"object","properties":{
                    "q0":{"type":"string","title":"Database?", "oneOf":[
                        {"const":"Postgres","title":"Postgres"},{"const":"MySQL","title":"MySQL"}]},
                    "q0__other":{"type":"string","title":"Other (type your own)"}
                }}
            }
        }))
        .await
        .unwrap();
    let request = harness.next("runtime_request.updated").await;
    assert_eq!(request["runtimeRequest"]["kind"], "user_input");
    let session = harness.runtime.session.clone();
    let answered = tokio::spawn(async move {
        session
            .respond(json!({
                "requestId": request["runtimeRequest"]["id"], "answers": {"q0":"SQLite"}
            }))
            .await
    });
    let answer = harness.agent.next().await.unwrap();
    assert_eq!(answer["id"], 7);
    assert_eq!(
        answer["result"],
        json!({"action":"accept","content":{"q0__other":"SQLite"}})
    );
    answered.await.unwrap().unwrap();
    harness
        .agent
        .answer(&prompt, json!({"stopReason":"end_turn"}))
        .await
        .unwrap();
    assert_eq!(harness.next("turn.terminal").await["status"], "completed");
}
