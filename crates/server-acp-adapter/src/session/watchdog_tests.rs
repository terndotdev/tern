//! A prompt the agent goes silent on, what the flavor finds it really ended as, and Stop on a
//! prompt that ended. Time is tokio's paused clock.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use tern_server_acp_core::flavor::{Flavor, PromptOutcome, PromptOutcomeCheck};
use tern_server_acp_core::model::AcpToolCallState;
use tern_server_provider::adapter::{Operation, SessionRuntime};
use tokio::time::Instant;

use super::tests::{Harness, opened_with, start};

const TIMEOUT: Duration = Duration::from_secs(15 * 60);

/// What the flavor's outcome check says, and whether it ran for a retired prompt.
#[derive(Default)]
struct Outcome {
    says: Mutex<Option<PromptOutcome>>,
    retired: Mutex<Option<bool>>,
}

impl PromptOutcomeCheck for Outcome {
    fn check(&self, _result: &Value, retired: bool) -> Option<PromptOutcome> {
        *self.retired.lock().unwrap() = Some(retired);
        self.says.lock().unwrap().clone()
    }
}

/// A flavor with Antigravity's watchdog, outcome check and soft Stop.
#[derive(Default)]
struct Watching {
    outcome: Arc<Outcome>,
}

impl Flavor for Watching {
    fn prompt_inactivity_timeout(&self) -> Option<Duration> {
        Some(TIMEOUT)
    }

    fn harness_name(&self) -> Option<&'static str> {
        Some("Agy")
    }

    fn watch_prompt_outcome_armed(&self) -> bool {
        true
    }

    fn watch_prompt_outcome(&self, _session_id: &str) -> Option<Arc<dyn PromptOutcomeCheck>> {
        Some(self.outcome.clone())
    }

    fn preserves_runtime_on_settled_interrupt(&self) -> bool {
        true
    }

    fn defers_finalize_for_background_work(&self, _initialize: &Value) -> bool {
        true
    }

    fn has_outliving_tools(&self) -> bool {
        true
    }

    fn tool_outlives_prompt(&self, tool_call: &AcpToolCallState) -> bool {
        tool_call.kind.as_deref() == Some("execute")
    }
}

async fn opened(flavor: Watching) -> Harness {
    opened_with(
        "full-access",
        json!({ "protocolVersion": 1, "agentCapabilities": {} }),
        Arc::new(flavor),
    )
    .await
}

async fn tool(harness: &mut Harness, update: &str, status: &str) {
    harness
        .agent
        .update(
            "s1",
            json!({
                "sessionUpdate": update,
                "toolCallId": "run-1",
                "kind": "execute",
                "title": "npm test",
                "status": status,
            }),
        )
        .await
        .unwrap();
}

/// The turn's end once the watchdog stopped it.
async fn timed_out(harness: &mut Harness) -> Value {
    harness
        .next_within("turn.terminal", 2 * TIMEOUT)
        .await
        .expect("the watchdog ends the turn")
}

#[tokio::test(start_paused = true)]
async fn a_silent_prompt_is_stopped_and_the_agent_restarted() {
    let mut harness = opened(Watching::default()).await;
    let started = Instant::now();
    start(&mut harness, "hi", "full-access").await;
    let terminal = timed_out(&mut harness).await;
    assert!(started.elapsed() >= TIMEOUT);
    assert_eq!(terminal["status"], "failed");
    assert_eq!(
        terminal["failure"]["message"],
        "Agy sent nothing for 15 minutes, so tern stopped the turn and restarted the agent. Send a message to continue."
    );
    let state = harness.runtime.session.lock();
    assert!(state.runtime_restart_required);
    assert!(state.runtime.is_none());
}

#[tokio::test(start_paused = true)]
async fn a_running_tool_pauses_the_watchdog() {
    let mut harness = opened(Watching::default()).await;
    start(&mut harness, "test it", "full-access").await;
    tool(&mut harness, "tool_call", "in_progress").await;
    let terminal = harness.next_within("turn.terminal", 4 * TIMEOUT).await;
    assert!(terminal.is_none(), "the turn ended while its tool ran");
    tool(&mut harness, "tool_call_update", "completed").await;
    let ended = Instant::now();
    assert_eq!(timed_out(&mut harness).await["status"], "failed");
    assert!(ended.elapsed() >= TIMEOUT);
}

/// The notice of a silent agent does not count whitespace as an answer. This limit does, as
/// upstream's: it stops the turn.
#[tokio::test(start_paused = true)]
async fn whitespace_alone_puts_the_watchdog_off() {
    let mut harness = opened(Watching::default()).await;
    start(&mut harness, "hi", "full-access").await;
    let almost = TIMEOUT - Duration::from_secs(1);
    assert!(harness.next_within("turn.terminal", almost).await.is_none());
    let content = json!({ "type": "text", "text": "\n" });
    let update = json!({ "sessionUpdate": "agent_message_chunk", "content": content });
    harness.agent.update("s1", update).await.unwrap();
    assert!(harness.next_within("turn.terminal", almost).await.is_none());
    assert_eq!(timed_out(&mut harness).await["status"], "failed");
}

#[tokio::test(start_paused = true)]
async fn a_silent_prompt_the_agent_had_finished_completes() {
    let flavor = Watching::default();
    *flavor.outcome.says.lock().unwrap() = Some(PromptOutcome::Completed);
    let outcome = flavor.outcome.clone();
    let mut harness = opened(flavor).await;
    start(&mut harness, "hi", "full-access").await;
    assert_eq!(timed_out(&mut harness).await["status"], "completed");
    assert_eq!(*outcome.retired.lock().unwrap(), Some(true));
}

#[tokio::test(start_paused = true)]
async fn a_failure_a_clean_stop_hid_fails_the_turn_and_breaks_the_thread() {
    let flavor = Watching::default();
    *flavor.outcome.says.lock().unwrap() = Some(PromptOutcome::Failed {
        failure: json!({ "class": "provider_error", "message": "Quota exhausted" }),
        thread_disposition: "broken".into(),
        resume_with: None,
    });
    let mut harness = opened(flavor).await;
    let (prompt, _) = start(&mut harness, "hi", "full-access").await;
    harness
        .agent
        .answer(&prompt, json!({ "stopReason": "end_turn" }))
        .await
        .unwrap();
    let terminal = harness.next("turn.terminal").await;
    assert_eq!(terminal["status"], "failed");
    assert_eq!(terminal["failure"]["message"], "Quota exhausted");
    assert_eq!(terminal["threadDisposition"], "broken");
    assert!(harness.runtime.session.lock().runtime_restart_required);
}

#[tokio::test(start_paused = true)]
async fn stop_after_the_prompt_ended_sends_no_cancel() {
    let mut harness = opened(Watching::default()).await;
    let (prompt, provider_turn_id) = start(&mut harness, "serve it", "full-access").await;
    tool(&mut harness, "tool_call", "in_progress").await;
    harness.next("turn_item.updated").await;
    harness
        .agent
        .answer(&prompt, json!({ "stopReason": "end_turn" }))
        .await
        .unwrap();
    while !harness
        .runtime
        .session
        .lock()
        .active_turn
        .as_ref()
        .is_some_and(|turn| turn.prompt_settled)
    {
        tokio::task::yield_now().await;
    }
    harness
        .runtime
        .run(
            Operation::InterruptTurn,
            json!({
                "providerThread": { "id": "pt1" },
                "providerTurnId": provider_turn_id,
            }),
        )
        .await
        .expect("Stop");
    assert_eq!(harness.next("turn.terminal").await["status"], "interrupted");
    // The agent's command goes on: no cancel reached it.
    assert!(harness.agent.try_next().unwrap().is_none());
}
