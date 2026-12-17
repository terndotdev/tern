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
