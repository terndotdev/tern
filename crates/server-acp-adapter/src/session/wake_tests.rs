//! What the agent says after its turn ended, for a flavor with post-settle continuations: the
//! offer the session makes, the run that replays the wakes, and the requests that wait for it.
//! Time is tokio's paused clock.

use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use tern_server_acp_core::flavor::Flavor;
use tern_server_acp_core::testing::FakeAgent;
use tern_server_provider::adapter::{Operation, SessionRuntime};
use tern_server_provider::event::{OfferGuard, SessionEvent};

use super::tests::{Harness, opened_with, start, turn};

/// A flavor that defers finalize and offers continuations, as Antigravity's does.
struct Waking;

impl Flavor for Waking {
    fn defers_finalize_for_background_work(&self, _initialize: &Value) -> bool {
        true
    }

    fn enables_post_settle_continuation(&self, _initialize: &Value) -> bool {
        true
    }

    fn wake_on_detached_request(&self) -> bool {
        true
    }
}

async fn opened() -> Harness {
    opened_with(
        "approval-required",
        json!({ "protocolVersion": 1, "agentCapabilities": {} }),
        Arc::new(Waking),
    )
    .await
}

/// Runs a turn to its end.
async fn completed_turn(harness: &mut Harness) {
    let (prompt, _) = start(harness, "build it", "approval-required").await;
    harness
        .agent
        .answer(&prompt, json!({ "stopReason": "end_turn" }))
        .await
        .unwrap();
    assert_eq!(harness.next("turn.terminal").await["status"], "completed");
}

async fn reply(harness: &mut Harness, text: &str) {
    harness
        .agent
        .update(
            "s1",
            json!({
                "sessionUpdate": "agent_message_chunk",
                "content": { "type": "text", "text": text },
            }),
        )
        .await
        .unwrap();
}

/// The next continuation offer, skipping events.
async fn offer(harness: &mut Harness) -> (Value, OfferGuard) {
    loop {
        if let SessionEvent::GuardedContinuationOffer { request, guard } =
            harness.events.recv().await.expect("an event")
        {
            return (request, guard);
        }
    }
}

/// Whether an offer comes within `wait`.
async fn offers_within(harness: &mut Harness, wait: Duration) -> bool {
    tokio::time::timeout(wait, offer(harness)).await.is_ok()
}

/// The continuation run's turn: the provider's own message, the second turn of the thread.
fn continuation_turn() -> Value {
    let mut input = turn("Background task completed.", "approval-required");
    input["message"]["createdBy"] = json!("agent");
    input["message"]["creationSource"] = json!("provider");
    input["providerTurnOrdinal"] = json!(2);
    input["runId"] = json!("r2");
    input
}

fn runs(
    guard: &OfferGuard,
    outcome: Result<(), String>,
) -> impl Future<Output = Option<Result<(), String>>> {
    guard
        .0
        .dispatch_if_current(Box::pin(async move { outcome }))
}

#[tokio::test(start_paused = true)]
async fn a_reply_after_the_turn_is_replayed_by_one_continuation_run() {
    let mut harness = opened().await;
    completed_turn(&mut harness).await;
    reply(&mut harness, "The build finished.").await;
    let (request, guard) = offer(&mut harness).await;
    assert_eq!(request["threadId"], "t1");
    assert_eq!(request["providerThreadId"], "pt1");
    assert_eq!(request["driver"], "acpRegistry");
    // One offer is out, so more output offers no other.
    reply(&mut harness, " All green.").await;
    assert!(!offers_within(&mut harness, Duration::from_secs(60)).await);
    assert_eq!(runs(&guard, Ok(())).await, Some(Ok(())));

    harness
        .runtime
        .run(Operation::StartTurn, continuation_turn())
        .await
        .expect("the run starts");
    let mut replied = Value::Null;
    let terminal = loop {
        let SessionEvent::Event { event, .. } = harness.events.recv().await.expect("an event")
        else {
            continue;
        };
        if event["type"] == "message.updated" && event["message"]["role"] == "assistant" {
            replied = event["message"]["text"].clone();
        }
        if event["type"] == "turn.terminal" {
            break event;
        }
    };
    assert_eq!(replied, "The build finished. All green.");
    assert_eq!(terminal["status"], "completed");
    // The run replayed the wakes instead of prompting the agent.
    assert!(harness.agent.try_next().unwrap().is_none());
}

#[tokio::test(start_paused = true)]
async fn an_offer_dispatches_only_while_it_is_current() {
    let mut harness = opened().await;
    completed_turn(&mut harness).await;
    reply(&mut harness, "Done.").await;
    let (_, guard) = offer(&mut harness).await;
    // A failed dispatch frees the session to offer again.
    assert_eq!(
        runs(&guard, Err("refused".into())).await,
        Some(Err("refused".into()))
    );
    reply(&mut harness, "Still done.").await;
    let (_, again) = offer(&mut harness).await;
    assert_eq!(runs(&guard, Ok(())).await, None);
    // A turn the user starts before the run leaves the wakes and the offer to it.
    let (prompt, _) = start(&mut harness, "next", "approval-required").await;
    assert_eq!(runs(&again, Ok(())).await, Some(Ok(())));
    harness
        .agent
        .answer(&prompt, json!({ "stopReason": "end_turn" }))
        .await
        .unwrap();
    harness.next("turn.terminal").await;
}

#[tokio::test(start_paused = true)]
async fn a_request_between_turns_waits_for_the_continuation_run() {
    let mut harness = opened().await;
    completed_turn(&mut harness).await;
    harness
        .agent
        .send(json!({
            "jsonrpc": "2.0",
            "id": 9,
            "method": "session/request_permission",
            "params": {
                "sessionId": "s1",
                "toolCall": { "toolCallId": "c1", "kind": "execute", "title": "Run tests" },
                "options": [
                    { "optionId": "once", "name": "Allow", "kind": "allow_once" },
                    { "optionId": "no", "name": "Reject", "kind": "reject_once" },
                ],
            },
        }))
        .await
        .unwrap();
    let (_, guard) = offer(&mut harness).await;
    assert_eq!(runs(&guard, Ok(())).await, Some(Ok(())));
    harness
        .runtime
        .run(Operation::StartTurn, continuation_turn())
        .await
        .expect("the run starts");
    let request = harness.next("runtime_request.updated").await;
    assert_eq!(request["runtimeRequest"]["status"], "pending");
    // It shows in the run that took it.
    let run = harness
        .runtime
        .session
        .lock()
        .active_turn
        .as_ref()
        .map(|turn| turn.run_id().clone());
    assert_eq!(run, Some(json!("r2")));
}

#[tokio::test(start_paused = true)]
async fn a_request_of_another_session_is_cancelled() {
    let mut harness = opened().await;
    completed_turn(&mut harness).await;
    harness
        .agent
        .send(json!({
            "jsonrpc": "2.0",
            "id": 10,
            "method": "session/request_permission",
            "params": {
                "sessionId": "child-1",
                "toolCall": { "toolCallId": "c2", "kind": "edit", "title": "Edit" },
                "options": [{ "optionId": "once", "name": "Allow", "kind": "allow_once" }],
            },
        }))
        .await
        .unwrap();
    let answer = harness.agent.next().await.unwrap();
    assert_eq!(answer["id"], 10);
    assert_eq!(answer["result"]["outcome"]["outcome"], "cancelled");
}

#[tokio::test(start_paused = true)]
async fn a_new_agent_drops_the_old_ones_wakes_and_offer() {
    let mut harness = opened().await;
    completed_turn(&mut harness).await;
    reply(&mut harness, "The build finished.").await;
    let (_, guard) = offer(&mut harness).await;
    let (mut next, reader, writer) = FakeAgent::pipes();
    harness
        .runtime
        .session
        .lock()
        .test_pipes
        .push((reader, writer));
    let replacing = tokio::spawn({
        let session = harness.runtime.session.clone();
        async move { session.replace_native_thread("t1").await }
    });
    let request = next.expect("initialize").await.unwrap();
    next.answer(
        &request,
        json!({ "protocolVersion": 1, "agentCapabilities": {} }),
    )
    .await
    .unwrap();
    let request = next.expect("session/new").await.unwrap();
    next.answer(&request, json!({ "sessionId": "s2" }))
        .await
        .unwrap();
    replacing.await.unwrap().expect("the new agent starts");
    assert_eq!(runs(&guard, Ok(())).await, None);
    assert!(harness.runtime.session.lock().wakes.buffer.is_empty());
}
