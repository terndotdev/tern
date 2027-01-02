//! When the provider session says that the agent does not answer, and when it stops saying so.
//! Time is tokio's paused clock.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use jiff::{SignedDuration, Timestamp};
use serde_json::{Value, json};
use tern_server_acp_core::flavor::{Flavor, Generic, SubagentStatus, SubagentUpdate};
use tern_server_acp_core::model::{AcpToolCallState, AcpToolCallStatus};
use tern_server_acp_core::testing::FakeAgent;
use tern_server_provider::adapter::{Operation, SessionRuntime};
use tern_server_provider::event::SessionEvent;
use tokio::time::Instant;

use super::silence::is_blank_text;
use super::tests::{Harness, SILENCE_NOTICE, host, opened_on, opened_with, start};
use crate::AcpHost;

const SECOND: Duration = Duration::from_secs(1);

/// A flavor whose `task` tool calls are subagents.
struct Tasks;

impl Flavor for Tasks {
    fn extract_subagent_update(&self, tool_call: &AcpToolCallState) -> Option<SubagentUpdate> {
        (tool_call.kind.as_deref() == Some("task")).then(|| SubagentUpdate {
            native_task_id: tool_call.tool_call_id.clone(),
            prompt: "look around".into(),
            title: None,
            model: None,
            status: match tool_call.status {
                Some(AcpToolCallStatus::Completed) => SubagentStatus::Completed,
                _ => SubagentStatus::Running,
            },
            child_session_id: None,
            result: None,
            suppress_normal_tool: None,
        })
    }

    fn reports_subagents(&self) -> bool {
        true
    }
}

async fn opened(runtime_mode: &str, flavor: Arc<dyn Flavor>) -> Harness {
    let initialize = json!({ "protocolVersion": 1, "agentCapabilities": {} });
    opened_with(runtime_mode, initialize, flavor).await
}

impl Harness {
    /// Since when the next report of the provider session within `limit` says that the agent is
    /// silent, `Some(None)` for one that says it is not.
    async fn silence_within(&mut self, limit: Duration) -> Option<Option<Timestamp>> {
        let report = self.next_within("provider_session.updated", limit).await?;
        let since = report["providerSession"].get("silentSince");
        Some(since.map(|since| since.as_str().unwrap().parse().unwrap()))
    }

    /// Takes the report that the agent is silent, which comes as the limit is over and not
    /// before, and counts from `answered`.
    async fn falls_silent(&mut self, answered: Instant) {
        let left = (answered + SILENCE_NOTICE).saturating_duration_since(Instant::now());
        assert_eq!(self.silence_within(left - SECOND).await, None, "too early");
        let since = self.silence_within(2 * SECOND).await;
        let since = since.expect("a report").expect("silent");
        let limit = SignedDuration::try_from(SILENCE_NOTICE).unwrap();
        // The report holds the computer's time, which goes on by itself.
        let off = Timestamp::now().duration_since(since) - limit;
        assert!(off.abs() < SignedDuration::from_secs(60), "{off:?} off");
    }

    async fn writes(&mut self, kind: &str, text: &str) {
        let content = json!({ "type": "text", "text": text });
        let update = json!({ "sessionUpdate": kind, "content": content });
        self.agent.update("s1", update).await.unwrap();
    }

    async fn calls(&mut self, update: &str, kind: &str, status: &str) {
        let update = json!({
            "sessionUpdate": update, "toolCallId": "call-1", "kind": kind, "title": "Work",
            "status": status,
        });
        self.agent.update("s1", update).await.unwrap();
    }
}

#[tokio::test(start_paused = true)]
async fn an_agent_that_does_not_answer_is_silent_until_something_arrives() {
    let mut harness = opened("full-access", Arc::new(Generic)).await;
    start(&mut harness, "hi", "full-access").await;
    harness.falls_silent(Instant::now()).await;
    // Said once, however long it lasts.
    assert_eq!(harness.silence_within(5 * SILENCE_NOTICE).await, None);
    harness.writes("agent_message_chunk", "Hello").await;
    assert_eq!(harness.silence_within(SECOND).await, Some(None));
    // It can fall silent again in the same turn.
    harness.falls_silent(Instant::now()).await;
}

/// What the user sets holds for the turn under way, from the next look at it.
#[tokio::test(start_paused = true)]
async fn another_time_until_the_notice_holds_for_the_turn_under_way() {
    let notice = Arc::new(Mutex::new(SILENCE_NOTICE));
    let asked = notice.clone();
    let host = Arc::new(AcpHost {
        silence_notice: Arc::new(move || *asked.lock().unwrap()),
        ..Arc::into_inner(host()).expect("a host of its own")
    });
    let initialize = json!({ "protocolVersion": 1, "agentCapabilities": {} });
    let mut harness = opened_on("full-access", initialize, Arc::new(Generic), host).await;
    start(&mut harness, "hi", "full-access").await;
    *notice.lock().unwrap() = 5 * SILENCE_NOTICE;
    let early = harness.silence_within(5 * SILENCE_NOTICE - SECOND).await;
    assert_eq!(early, None);
    assert!(harness.silence_within(2 * SECOND).await.flatten().is_some());
}

/// An agent whose provider refused every request sent one line break at each of its retries, so
/// its turn went on as "Working" for as long as the user let it.
#[tokio::test(start_paused = true)]
async fn whitespace_alone_neither_puts_silence_off_nor_ends_it() {
    let mut harness = opened("full-access", Arc::new(Generic)).await;
    start(&mut harness, "hi", "full-access").await;
    let started = Instant::now();
    assert_eq!(harness.silence_within(SILENCE_NOTICE / 2).await, None);
    harness.writes("agent_message_chunk", "\n").await;
    harness.writes("agent_thought_chunk", " \n\t").await;
    harness.falls_silent(started).await;
    harness.writes("agent_message_chunk", "\n").await;
    harness.writes("agent_thought_chunk", "\n").await;
    assert_eq!(harness.silence_within(SILENCE_NOTICE).await, None);
    harness.writes("agent_thought_chunk", "Hm").await;
    assert_eq!(harness.silence_within(SECOND).await, Some(None));
}

#[test]
fn only_a_message_or_a_thought_of_whitespace_is_blank() {
    let text = |text: &str| json!({ "type": "text", "text": text });
    let image = json!({ "type": "image", "mimeType": "image/png", "data": "" });
    for (kind, content, blank) in [
        ("agent_message_chunk", text("\n"), true),
        ("agent_message_chunk", text(""), true),
        ("agent_message_chunk", text("\na"), false),
        ("agent_message_chunk", image.clone(), false),
        ("agent_thought", Value::Null, true),
        ("agent_message", json!([]), true),
        ("agent_message", json!([text("\n"), text(" ")]), true),
        ("agent_message", json!([text("\n"), image]), false),
        ("tool_call_content_chunk", text("\n"), false),
        ("plan", Value::Null, false),
    ] {
        let update = json!({ "sessionUpdate": kind, "content": content });
        assert_eq!(is_blank_text(&update), blank, "{update}");
    }
}

#[tokio::test(start_paused = true)]
async fn an_agent_is_not_silent_while_a_tool_or_a_subagent_runs() {
    for kind in ["execute", "task"] {
        let mut harness = opened("full-access", Arc::new(Tasks)).await;
        start(&mut harness, "look", "full-access").await;
        harness.calls("tool_call", kind, "in_progress").await;
        assert_eq!(harness.silence_within(5 * SILENCE_NOTICE).await, None);
        harness.calls("tool_call_update", kind, "completed").await;
        harness.falls_silent(Instant::now()).await;
        // What it starts next ends its silence as well.
        let next = json!({
            "sessionUpdate": "tool_call", "toolCallId": "call-2", "kind": kind, "title": "More",
            "status": "in_progress",
        });
        harness.agent.update("s1", next).await.unwrap();
        assert_eq!(harness.silence_within(SECOND).await, Some(None), "{kind}");
    }
}

#[tokio::test(start_paused = true)]
async fn an_agent_is_not_silent_while_its_request_waits_for_the_user() {
    let mut harness = opened("approval-required", Arc::new(Generic)).await;
    start(&mut harness, "edit it", "approval-required").await;
    harness.falls_silent(Instant::now()).await;
    let request = json!({
        "jsonrpc": "2.0", "id": 7, "method": "session/request_permission",
        "params": {
            "sessionId": "s1",
            "toolCall": { "toolCallId": "c1", "kind": "edit", "title": "Edit a.rs" },
            "options": [{ "optionId": "once", "name": "Allow", "kind": "allow_once" }],
        },
    });
    harness.agent.send(request).await.unwrap();
    assert_eq!(harness.silence_within(SECOND).await, Some(None));
    let request = harness.next("runtime_request.updated").await;
    assert_eq!(harness.silence_within(5 * SILENCE_NOTICE).await, None);
    let answering = tokio::spawn({
        let session = harness.runtime.session.clone();
        let answer = json!({ "requestId": request["runtimeRequest"]["id"], "decision": "accept" });
        async move { session.respond(answer).await }
    });
    assert_eq!(harness.agent.next().await.unwrap()["id"], 7);
    answering.await.unwrap().expect("the answer goes out");
    harness.falls_silent(Instant::now()).await;
}

/// The reports of the provider session and the turn's end, in the order they come up to that.
async fn ending(harness: &mut Harness) -> Vec<String> {
    let mut seen = Vec::new();
    loop {
        let SessionEvent::Event { event, .. } = harness.events.recv().await.expect("an event")
        else {
            continue;
        };
        if event["type"] == "provider_session.updated" {
            let silent = event["providerSession"].get("silentSince").is_some();
            seen.push(if silent { "silent" } else { "answers" }.to_owned());
        } else if event["type"] == "turn.terminal" {
            seen.push(event["status"].as_str().unwrap().to_owned());
            return seen;
        }
    }
}

#[tokio::test(start_paused = true)]
async fn silence_ends_with_the_turn_however_that_ends() {
    for end in ["completed", "failed", "interrupted", "exited"] {
        let mut harness = opened("full-access", Arc::new(Generic)).await;
        let (prompt, provider_turn_id) = start(&mut harness, "hi", "full-access").await;
        harness.falls_silent(Instant::now()).await;
        let agent = &mut harness.agent;
        let status = match end {
            "completed" => {
                let result = json!({ "stopReason": "end_turn" });
                agent.answer(&prompt, result).await.unwrap();
                end
            }
            "failed" => {
                agent.fail(&prompt, -32000, "Overloaded").await.unwrap();
                end
            }
            "interrupted" => {
                let stop = json!({
                    "providerThread": { "id": "pt1" }, "providerTurnId": provider_turn_id,
                });
                let session = harness.runtime.session.clone();
                tokio::spawn(async move { session.interrupt_turn(stop).await });
                agent.expect("session/cancel").await.unwrap();
                let result = json!({ "stopReason": "cancelled" });
                agent.answer(&prompt, result).await.unwrap();
                end
            }
            _ => {
                harness.agent = FakeAgent::pipes().0;
                "failed"
            }
        };
        assert_eq!(ending(&mut harness).await, ["answers", status], "{end}");
        let session = harness.runtime.session.clone();
        assert!(!session.lock().provider_session.contains_key("silentSince"));
        // Between turns there is nothing to answer.
        assert_eq!(harness.next_within("none", 5 * SILENCE_NOTICE).await, None);
        assert!(!session.lock().provider_session.contains_key("silentSince"));
    }
}

/// The user's next message waits for an answer of its own.
#[tokio::test(start_paused = true)]
async fn a_steer_counts_the_silence_anew() {
    struct Steering;
    impl Flavor for Steering {
        fn steers_with_prompt(&self, _initialize: &Value) -> bool {
            true
        }
    }
    let mut harness = opened("full-access", Arc::new(Steering)).await;
    let (_, provider_turn_id) = start(&mut harness, "hi", "full-access").await;
    harness.falls_silent(Instant::now()).await;
    let steer = json!({
        "threadId": "t1", "runId": "r1", "providerThread": { "id": "pt1" },
        "providerTurnId": provider_turn_id,
        "message": { "messageId": "m2", "text": "still there?", "attachments": [] },
    });
    harness
        .runtime
        .run(Operation::SteerTurn, steer)
        .await
        .expect("the steer goes out");
    assert_eq!(harness.silence_within(SECOND).await, Some(None));
    harness.falls_silent(Instant::now()).await;
}
