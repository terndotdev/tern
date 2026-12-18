//! A message sent while the turn runs, for an agent that reads a prompt sent mid-turn as a
//! steer: the new prompt carries the turn on, and a failure the session can carry on from is
//! resent once.

use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use tern_server_acp_core::flavor::{Flavor, Generic, PromptOutcome, PromptOutcomeCheck};
use tern_server_provider::adapter::{Operation, SessionRuntime};
use tern_server_provider::event::SessionEvent;

use super::tests::{Harness, opened_with, start};

/// The outcomes the flavor's check finds, one per prompt.
#[derive(Default)]
struct Outcomes(Mutex<Vec<Option<PromptOutcome>>>);

impl PromptOutcomeCheck for Outcomes {
    fn check(&self, _result: &Value, _retired: bool) -> Option<PromptOutcome> {
        let mut outcomes = self.0.lock().unwrap();
        if outcomes.is_empty() {
            None
        } else {
            outcomes.remove(0)
        }
    }
}

/// A flavor that steers with a prompt, as Antigravity's does.
#[derive(Default)]
struct Steering {
    outcomes: Arc<Outcomes>,
}

impl Flavor for Steering {
    fn steers_with_prompt(&self, _initialize: &Value) -> bool {
        true
    }

    fn watch_prompt_outcome_armed(&self) -> bool {
        true
    }

    fn watch_prompt_outcome(&self, _session_id: &str) -> Option<Arc<dyn PromptOutcomeCheck>> {
        Some(self.outcomes.clone())
    }
}

const INITIALIZE: fn() -> Value = || json!({ "protocolVersion": 1, "agentCapabilities": {} });

fn steer(provider_turn_id: &str, text: &str) -> Value {
    json!({
        "threadId": "t1",
        "runId": "r1",
        "providerThread": { "id": "pt1" },
        "providerTurnId": provider_turn_id,
        "message": { "messageId": "m2", "text": text, "attachments": [] },
        "appContext": [{ "key": "editor", "text": "a.rs is open" }],
    })
}

fn texts(prompt: &Value) -> Vec<String> {
    prompt["params"]["prompt"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|block| block["text"].as_str().map(str::to_owned))
        .collect()
}

async fn steered(harness: &mut Harness, provider_turn_id: &str, text: &str) -> Value {
    let steering = tokio::spawn({
        let session = harness.runtime.session.clone();
        let input = steer(provider_turn_id, text);
        async move { session.steer_turn(input).await }
    });
    let prompt = harness.agent.expect("session/prompt").await.unwrap();
    steering.await.unwrap().expect("the steer went out");
    prompt
}

#[tokio::test]
async fn a_steer_sends_a_prompt_that_carries_the_turn_on() {
    let mut harness = opened_with("full-access", INITIALIZE(), Arc::new(Steering::default())).await;
    assert!(harness.runtime.session.steers());
    let (first, provider_turn_id) = start(&mut harness, "build it", "full-access").await;
    let second = steered(&mut harness, &provider_turn_id, "also test it").await;
    let sent = texts(&second);
    assert!(
        sent[0].contains("a.rs is open"),
        "the app context goes first"
    );
    assert!(sent.iter().any(|text| text == "also test it"));
    // The first prompt's answer no longer ends the turn.
    harness
        .agent
        .answer(&first, json!({ "stopReason": "end_turn" }))
        .await
        .unwrap();
    harness
        .agent
        .answer(&second, json!({ "stopReason": "end_turn" }))
        .await
        .unwrap();
    let terminal = harness.next("turn.terminal").await;
    assert_eq!(terminal["status"], "completed");
    // The app context the steer delivered is not sent again.
    let session = &harness.runtime.session;
    assert_eq!(
        session.lock().delivered_app_context["s1"]["editor"],
        "a.rs is open"
    );
}

#[tokio::test]
async fn an_agent_that_does_not_steer_refuses() {
    let mut harness = opened_with("full-access", INITIALIZE(), Arc::new(Generic)).await;
    let (_, provider_turn_id) = start(&mut harness, "build it", "full-access").await;
    let error = harness
        .runtime
        .run(Operation::SteerTurn, steer(&provider_turn_id, "more"))
        .await
        .expect_err("refused");
    assert!(format!("{error:?}").contains("ProviderAdapterSteerRunUnsupportedError"));
}

#[tokio::test]
async fn a_steer_of_a_turn_that_ended_fails() {
    let mut harness = opened_with("full-access", INITIALIZE(), Arc::new(Steering::default())).await;
    let (prompt, provider_turn_id) = start(&mut harness, "build it", "full-access").await;
    harness
        .agent
        .answer(&prompt, json!({ "stopReason": "end_turn" }))
        .await
        .unwrap();
    harness.next("turn.terminal").await;
    let error = harness
        .runtime
        .run(Operation::SteerTurn, steer(&provider_turn_id, "more"))
        .await
        .expect_err("refused");
    let error = format!("{error:?}");
    assert!(error.contains("ProviderAdapterSteerRunError"));
    assert!(error.contains("is not active and cannot be steered"));
}

#[tokio::test]
async fn a_hidden_failure_the_session_can_carry_on_from_is_resent_once() {
    let flavor = Steering::default();
    flavor
        .outcomes
        .0
        .lock()
        .unwrap()
        .push(Some(PromptOutcome::Failed {
            failure: json!({ "class": "provider_error", "message": "Rate limited" }),
            thread_disposition: "reusable".into(),
            resume_with: Some("Continue where you left off.".into()),
        }));
    let mut harness = opened_with("full-access", INITIALIZE(), Arc::new(flavor)).await;
    let (first, _) = start(&mut harness, "build it", "full-access").await;
    harness
        .agent
        .answer(&first, json!({ "stopReason": "end_turn" }))
        .await
        .unwrap();
    let resumed = harness.agent.expect("session/prompt").await.unwrap();
    assert!(
        texts(&resumed)
            .iter()
            .any(|text| text == "Continue where you left off.")
    );
    harness
        .agent
        .answer(&resumed, json!({ "stopReason": "end_turn" }))
        .await
        .unwrap();
    let mut retry = Vec::new();
    let terminal = loop {
        let SessionEvent::Event { event, .. } = harness.events.recv().await.expect("an event")
        else {
            continue;
        };
        if event["type"] == "turn_item.updated" && event["turnItem"]["type"] == "error" {
            retry.push(event["turnItem"]["status"].clone());
        }
        if event["type"] == "turn.terminal" {
            break event;
        }
    };
    assert_eq!(terminal["status"], "completed");
    assert_eq!(retry, [json!("running"), json!("completed")]);
}

/// Sends the agent's `kind` chunk of `text`, as Antigravity streams it: without a message id.
async fn chunk(harness: &mut Harness, kind: &str, text: &str) {
    harness
        .agent
        .update(
            "s1",
            json!({ "sessionUpdate": kind, "content": { "type": "text", "text": text } }),
        )
        .await
        .unwrap();
}

/// The completed items of `kind` until the turn ends, in the order they first completed: id,
/// ordinal and latest text. A reply written again as a final answer stays one item.
async fn completed_until_terminal(harness: &mut Harness, kind: &str) -> Vec<(Value, i64, Value)> {
    let mut completed: Vec<(Value, i64, Value)> = Vec::new();
    loop {
        let SessionEvent::Event { event, .. } = harness.events.recv().await.expect("an event")
        else {
            continue;
        };
        if event["type"] == "turn.terminal" {
            assert_eq!(event["status"], "completed");
            return completed;
        }
        let item = &event["turnItem"];
        if event["type"] == "turn_item.updated"
            && item["type"] == kind
            && item["status"] == "completed"
        {
            let ordinal = item["ordinal"].as_i64().expect("an ordinal");
            match completed.iter_mut().find(|(id, ..)| *id == item["id"]) {
                Some(known) => {
                    assert_eq!(known.1, ordinal, "an item keeps its place");
                    known.2 = item["text"].clone();
                }
                None => completed.push((item["id"].clone(), ordinal, item["text"].clone())),
            }
        }
    }
}

/// Steers the running turn after `kind` text, then streams more of it and ends both prompts.
async fn text_around_a_steer(kind: &str, chunk_kind: &str) -> Vec<(Value, i64, Value)> {
    let mut harness = opened_with("full-access", INITIALIZE(), Arc::new(Steering::default())).await;
    let (first, provider_turn_id) = start(&mut harness, "build it", "full-access").await;
    chunk(&mut harness, chunk_kind, "Building.").await;
    // The text before the steer reached the turn.
    loop {
        let event = harness.next("turn_item.updated").await;
        if event["turnItem"]["type"] == kind {
            break;
        }
    }
    let second = steered(&mut harness, &provider_turn_id, "also test it").await;
    chunk(&mut harness, chunk_kind, "Tested.").await;
    harness
        .agent
        .answer(&first, json!({ "stopReason": "end_turn" }))
        .await
        .unwrap();
    harness
        .agent
        .answer(&second, json!({ "stopReason": "end_turn" }))
        .await
        .unwrap();
    completed_until_terminal(&mut harness, kind).await
}

#[tokio::test]
async fn the_reply_to_a_steer_is_a_new_message_after_the_one_before() {
    let completed = text_around_a_steer("assistant_message", "agent_message_chunk").await;
    let [
        (before_id, before, before_text),
        (after_id, after, after_text),
    ] = &completed[..]
    else {
        panic!("two completed replies, not {completed:?}");
    };
    assert_eq!(before_text, "Building.");
    assert_eq!(after_text, "Tested.");
    assert_ne!(before_id, after_id);
    assert!(before < after, "the reply to the steer comes after");
}

#[tokio::test]
async fn reasoning_after_a_steer_is_a_new_item_after_the_one_before() {
    let completed = text_around_a_steer("reasoning", "agent_thought_chunk").await;
    let [
        (before_id, before, before_text),
        (after_id, after, after_text),
    ] = &completed[..]
    else {
        panic!("two completed reasonings, not {completed:?}");
    };
    assert_eq!(before_text, "Building.");
    assert_eq!(after_text, "Tested.");
    assert_ne!(before_id, after_id);
    assert!(before < after, "the reasoning after the steer comes after");
}
