//! Background work and wakes on a scripted SDK: what the provider thread lists while work runs,
//! the continuation Claude's own turn asks for, and what that run shows.

use std::time::Duration;

use serde_json::{Value, json};
use tern_server_provider::event::{OfferGuard, SessionEvent};
use tokio::sync::mpsc;

use super::tests::harness;
use super::turn_tests::{of_type, prompt, success, turn_input, until_terminal};

/// Events until a continuation offer, with the offer.
async fn until_offer(events: &mut mpsc::Receiver<SessionEvent>) -> (Vec<Value>, Value, OfferGuard) {
    let mut seen = Vec::new();
    loop {
        let event = tokio::time::timeout(Duration::from_secs(5), events.recv())
            .await
            .expect("the offer comes")
            .expect("the session sends events");
        match event {
            SessionEvent::Event { event, .. } => seen.push(event),
            SessionEvent::GuardedContinuationOffer { request, guard } => {
                return (seen, request, guard);
            }
            _ => {}
        }
    }
}

fn continuation_input(attempt: &str) -> Value {
    let mut input = turn_input(attempt, "");
    input["message"]["createdBy"] = json!("agent");
    input["message"]["creationSource"] = json!("provider");
    input["providerTurnOrdinal"] = json!(2);
    input
}

#[tokio::test]
async fn background_work_finishing_after_the_turn_wakes_the_thread() {
    let mut harness = harness();
    harness
        .session
        .start_turn(turn_input("a1", "run the tests"))
        .await
        .unwrap();
    prompt(&harness, 0).await;
    let query = harness.sdk.query(0);
    query.emit(json!({
        "type": "assistant", "uuid": "a-1", "parent_tool_use_id": null,
        "message": { "id": "m-1", "model": "claude-opus-5-5", "content": [
            { "type": "tool_use", "id": "bash-1", "name": "Bash",
              "input": { "command": "npm test", "run_in_background": true } },
        ] },
    }));
    query.emit(json!({
        "type": "system", "subtype": "task_started", "task_id": "task-1", "tool_use_id": "bash-1",
        "task_type": "local_bash", "is_backgrounded": true, "description": "npm test",
    }));
    query.emit(success("Started the tests."));
    let events = until_terminal(&mut harness.events).await;
    let threads = of_type(&events, "provider_thread.updated");
    let listed = &threads.last().unwrap()["providerThread"]["pendingBackgroundTasks"];
    assert_eq!(listed[0]["taskId"], "task-1");
    assert_eq!(listed[0]["kind"], "command");
    assert_eq!(listed[0]["command"], "npm test");

    // The tests finish while the thread is idle, and Claude starts a turn on its own.
    query.emit(json!({
        "type": "system", "subtype": "task_notification", "task_id": "task-1",
        "status": "completed", "summary": "npm test passed",
    }));
    query.emit(json!({ "type": "system", "subtype": "init", "session_id": "native-1" }));
    query.emit(json!({
        "type": "assistant", "uuid": "a-2", "parent_tool_use_id": null,
        "message": { "id": "m-2", "model": "claude-opus-5-5", "content": [
            { "type": "text", "text": "All tests passed." },
        ] },
    }));
    let (seen, request, guard) = until_offer(&mut harness.events).await;
    // The roster no longer lists the finished command.
    let idle = of_type(&seen, "provider_thread.updated");
    assert_eq!(
        idle.last().unwrap()["providerThread"]["pendingBackgroundTasks"],
        json!([])
    );
    assert_eq!(request["threadId"], "thread-1");
    assert_eq!(request["providerThreadId"], "provider-thread-1");
    assert_eq!(request["detail"], "npm test passed");
    assert_eq!(
        request["notification"],
        json!({
            "source": { "kind": "command" },
            "outcome": "completed",
            "summary": "Command \"npm test\" finished",
        })
    );
    // The offer runs once; a second dispatch after it started does nothing.
    let dispatched = guard
        .0
        .dispatch_if_current(Box::pin(async { Ok(()) }))
        .await;
    assert_eq!(dispatched, Some(Ok(())));

    query.emit(json!({
        "type": "result", "subtype": "success", "is_error": false, "result": "All tests passed.",
        "uuid": "result-2", "num_turns": 1, "usage": { "input_tokens": 3, "output_tokens": 2 },
    }));
    harness
        .session
        .start_turn(continuation_input("a2"))
        .await
        .unwrap();
    let events = until_terminal(&mut harness.events).await;
    let reply = of_type(&events, "message.updated")
        .into_iter()
        .find(|event| event["message"]["role"] == "assistant")
        .unwrap();
    assert_eq!(reply["message"]["text"], "All tests passed.");
    assert_eq!(
        events.last().unwrap()["status"],
        "completed",
        "the run settles with Claude's result"
    );
    // The continuation sent Claude nothing.
    assert_eq!(harness.sdk.query(0).sent().len(), 1);
    assert_eq!(
        guard
            .0
            .dispatch_if_current(Box::pin(async { Ok(()) }))
            .await,
        None
    );
}

#[tokio::test]
async fn a_continuation_with_nothing_to_show_completes_at_once() {
    let mut harness = harness();
    harness
        .session
        .start_turn(turn_input("a1", "hi"))
        .await
        .unwrap();
    prompt(&harness, 0).await;
    harness.sdk.query(0).emit(success("Hello."));
    until_terminal(&mut harness.events).await;
    harness
        .session
        .start_turn(continuation_input("a2"))
        .await
        .unwrap();
    let events = until_terminal(&mut harness.events).await;
    assert_eq!(events.last().unwrap()["status"], "completed");
}

#[tokio::test]
async fn a_background_subagent_that_finishes_while_idle_ends_and_wakes_the_thread() {
    let mut harness = harness();
    harness
        .session
        .start_turn(turn_input("a1", "review"))
        .await
        .unwrap();
    prompt(&harness, 0).await;
    let query = harness.sdk.query(0);
    query.emit(json!({
        "type": "system", "subtype": "task_started", "task_id": "task-1", "tool_use_id": "agent-1",
        "task_type": "local_agent", "is_backgrounded": true, "description": "Review", "prompt": "Review src/",
    }));
    query.emit(success("Started a reviewer."));
    until_terminal(&mut harness.events).await;
    query.emit(json!({
        "type": "system", "subtype": "task_notification", "task_id": "task-1", "tool_use_id": "agent-1",
        "status": "failed", "summary": "Could not read src/",
    }));
    let (seen, request, _guard) = until_offer(&mut harness.events).await;
    let ended = of_type(&seen, "subagent.updated");
    assert_eq!(ended.last().unwrap()["subagent"]["status"], "failed");
    assert_eq!(request["notification"]["outcome"], "failed");
    assert_eq!(
        request["notification"]["summary"],
        "Subagent \"Review\" failed"
    );
    assert_eq!(
        request["notification"]["source"]["childThreadId"],
        ended.last().unwrap()["subagent"]["childThreadId"]
    );
}
