//! Background work and wakes on a scripted SDK: what the provider thread lists while work runs,
//! the continuation Claude's own turn asks for, and what that run shows.

use std::time::Duration;

use serde_json::{Value, json};
use tern_server_provider::adapter::{Opened, Operation, SessionRuntime};
use tern_server_provider::event::{OfferGuard, SessionEvent};
use tokio::sync::mpsc;

use super::ClaudeSessionRuntime;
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
async fn background_wait_changes_the_live_roster_between_turns() {
    let mut harness = harness();
    let runtime = ClaudeSessionRuntime {
        session: harness.session.clone(),
        opened: Opened::default(),
    };
    let operation = Operation::AwaitBackgroundTasks;
    assert!(runtime.supports(operation));
    harness
        .session
        .start_turn(turn_input("a1", "run the checks"))
        .await
        .unwrap();
    prompt(&harness, 0).await;
    let query = harness.sdk.query(0).unwrap();
    query
        .emit(json!({
            "type": "system", "subtype": "init", "session_id": "native-replacement",
        }))
        .unwrap();
    query
        .emit(json!({
            "type": "system", "subtype": "task_started", "task_id": "checks",
            "task_type": "local_bash", "is_backgrounded": true, "description": "Run checks",
        }))
        .unwrap();
    query.emit(success("Checks started.")).unwrap();
    let events = until_terminal(&mut harness.events).await;
    assert!(harness.session.lock().active_turn.is_none());

    let threads = of_type(&events, "provider_thread.updated");
    let provider_thread = &threads.last().unwrap()["providerThread"];
    assert_eq!(
        provider_thread["nativeThreadRef"]["nativeId"],
        "native-replacement"
    );
    let mut wait = json!({
        "providerThread": provider_thread, "taskIds": ["checks", "gone", "checks"],
        "awaited": true,
    });
    let mut wrong_thread = wait.clone();
    wrong_thread["providerThread"]["nativeThreadRef"]["nativeId"] = json!("another-native");
    assert_eq!(
        runtime.run(operation, wrong_thread).await.unwrap(),
        json!({ "matched": [] })
    );
    for waiting in [true, false, true] {
        wait["awaited"] = json!(waiting);
        assert_eq!(
            runtime.run(operation, wait.clone()).await.unwrap(),
            json!({ "matched": ["checks"] })
        );
        let roster = next_roster(&mut harness.events).await;
        assert_eq!(roster[0]["taskId"], "checks");
        assert_eq!(roster[0]["awaited"] == true, waiting);
    }

    query
        .emit(json!({
            "type": "system", "subtype": "task_notification", "task_id": "checks",
            "status": "completed", "summary": "Checks passed",
        }))
        .unwrap();
    next_roster(&mut harness.events).await;
    assert_eq!(
        runtime.run(operation, wait).await.unwrap(),
        json!({ "matched": [] })
    );
}

async fn next_roster(events: &mut mpsc::Receiver<SessionEvent>) -> Value {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let SessionEvent::Event { event, .. } = events.recv().await.unwrap()
                && event["type"] == "provider_thread.updated"
            {
                return event["providerThread"]["pendingBackgroundTasks"].clone();
            }
        }
    })
    .await
    .expect("the provider publishes its updated roster")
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
    let query = harness.sdk.query(0).unwrap();
    query
        .emit(json!({
            "type": "assistant", "uuid": "a-1", "parent_tool_use_id": null,
            "message": { "id": "m-1", "model": "claude-opus-5-5", "content": [
                { "type": "tool_use", "id": "bash-1", "name": "Bash",
                  "input": { "command": "npm test", "run_in_background": true } },
            ] },
        }))
        .unwrap();
    query.emit(json!({
        "type": "system", "subtype": "task_started", "task_id": "task-1", "tool_use_id": "bash-1",
        "task_type": "local_bash", "is_backgrounded": true, "description": "npm test",
    })).unwrap();
    query.emit(success("Started the tests.")).unwrap();
    let events = until_terminal(&mut harness.events).await;
    let threads = of_type(&events, "provider_thread.updated");
    let listed = &threads.last().unwrap()["providerThread"]["pendingBackgroundTasks"];
    assert_eq!(listed[0]["taskId"], "task-1");
    assert_eq!(listed[0]["kind"], "command");
    assert_eq!(listed[0]["command"], "npm test");

    // The tests finish while the thread is idle, and Claude starts a turn on its own.
    query
        .emit(json!({
            "type": "system", "subtype": "task_notification", "task_id": "task-1",
            "status": "completed", "summary": "npm test passed",
        }))
        .unwrap();
    query
        .emit(json!({ "type": "system", "subtype": "init", "session_id": "native-1" }))
        .unwrap();
    query
        .emit(json!({
            "type": "assistant", "uuid": "a-2", "parent_tool_use_id": null,
            "message": { "id": "m-2", "model": "claude-opus-5-5", "content": [
                { "type": "text", "text": "All tests passed." },
            ] },
        }))
        .unwrap();
    let (seen, request, guard) = until_offer(&mut harness.events).await;
    // The finished command stays listed, owed a wake, until the wake runs.
    let idle = of_type(&seen, "provider_thread.updated");
    let idle = idle.last().unwrap();
    assert_eq!(
        idle["providerThread"]["pendingBackgroundTasks"][0]["taskId"],
        "task-1"
    );
    assert_eq!(idle["pendingBackgroundWork"], true);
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
    })).unwrap();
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
    assert_eq!(harness.sdk.query(0).unwrap().sent().unwrap().len(), 1);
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
    harness
        .sdk
        .query(0)
        .unwrap()
        .emit(success("Hello."))
        .unwrap();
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
    let query = harness.sdk.query(0).unwrap();
    query.emit(json!({
        "type": "system", "subtype": "task_started", "task_id": "task-1", "tool_use_id": "agent-1",
        "task_type": "local_agent", "is_backgrounded": true, "description": "Review", "prompt": "Review src/",
    })).unwrap();
    query.emit(success("Started a reviewer.")).unwrap();
    until_terminal(&mut harness.events).await;
    // The reviewer still works, so the account's folder is still in use.
    let home = harness.home.path().join(".claude").display().to_string();
    assert!(harness.works_in(&home));
    query.emit(json!({
        "type": "system", "subtype": "task_notification", "task_id": "task-1", "tool_use_id": "agent-1",
        "status": "failed", "summary": "Could not read src/",
    })).unwrap();
    let (seen, request, guard) = until_offer(&mut harness.events).await;
    assert!(harness.works_in(&home));
    guard.0.clear_if_current();
    assert!(!harness.works_in(&home));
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

#[tokio::test]
async fn a_background_timer_is_awaited_and_an_interrupted_turn_drops_the_roster() {
    let mut harness = harness();
    harness
        .session
        .start_turn(turn_input("a1", "wait a minute"))
        .await
        .unwrap();
    prompt(&harness, 0).await;
    let query = harness.sdk.query(0).unwrap();
    query
        .emit(json!({
            "type": "assistant", "uuid": "a-1", "parent_tool_use_id": null,
            "message": { "id": "m-1", "model": "claude-opus-5-5", "content": [
                { "type": "tool_use", "id": "bash-1", "name": "Bash",
                  "input": { "command": "sleep 60 && echo done", "run_in_background": true } },
                { "type": "tool_use", "id": "bash-2", "name": "Bash",
                  "input": { "command": "npm run dev" } },
            ] },
        }))
        .unwrap();
    query.emit(json!({
        "type": "system", "subtype": "task_started", "task_id": "timer", "tool_use_id": "bash-1",
        "task_type": "local_bash", "is_backgrounded": true, "description": "Wait a minute",
    })).unwrap();
    // A foreground command Claude later moves to the background first shows in the roster.
    query.emit(json!({
        "type": "system", "subtype": "task_started", "task_id": "server", "tool_use_id": "bash-2",
        "task_type": "local_bash", "is_backgrounded": false, "description": "Dev server",
    })).unwrap();
    query
        .emit(json!({
            "type": "system", "subtype": "background_tasks_changed", "tasks": [
                { "task_id": "timer", "task_type": "local_bash", "description": "Wait a minute" },
                { "task_id": "server", "task_type": "local_bash", "description": "Dev server" },
            ],
        }))
        .unwrap();
    let provider_turn_id = tern_server_provider::ids::provider_turn("claudeAgent", "turn:a1");
    harness
        .session
        .interrupt_turn(json!({
            "providerThread": { "id": "provider-thread-1" },
            "providerTurnId": provider_turn_id,
        }))
        .await
        .unwrap();
    let events = until_terminal(&mut harness.events).await;
    let threads = of_type(&events, "provider_thread.updated");
    let listed = threads
        .iter()
        .map(|event| &event["providerThread"]["pendingBackgroundTasks"])
        .find(|tasks| tasks.as_array().is_some_and(|tasks| tasks.len() == 2))
        .expect("the roster lists both commands");
    assert_eq!(listed[0]["taskId"], "timer");
    assert_eq!(listed[0]["awaited"], true, "the agent waits on its timer");
    assert_eq!(listed[1]["taskId"], "server");
    assert_eq!(listed[1]["command"], "npm run dev");
    assert!(listed[1].get("awaited").is_none());
    assert_eq!(
        threads.last().unwrap()["providerThread"]["pendingBackgroundTasks"],
        json!([]),
        "a stopped turn takes its background work with it"
    );
}
