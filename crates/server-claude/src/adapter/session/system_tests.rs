//! What Claude Code says beside the reply, on a scripted SDK: compaction, retries and the retry
//! budget, notices, MCP sign-ins and the goal.

use std::time::Duration;

use serde_json::{Value, json};
use tern_server_provider::event::SessionEvent;

use super::state::ActiveTurn;
use super::tests::{Harness, RETRY_MINUTES, harness};
use super::turn_tests::{DEADLINE, of_type, prompt, success, turn_input, until_terminal};

async fn started(text: &str) -> Harness {
    let harness = harness();
    harness
        .session
        .start_turn(turn_input("a1", text))
        .await
        .unwrap();
    prompt(&harness, 0).await;
    harness
}

fn items<'a>(events: &'a [Value], kind: &str) -> Vec<&'a Value> {
    of_type(events, "turn_item.updated")
        .into_iter()
        .map(|event| &event["turnItem"])
        .filter(|item| item["type"] == kind)
        .collect()
}

fn system(subtype: &str, fields: Value) -> Value {
    let mut frame = json!({ "type": "system", "subtype": subtype, "session_id": "native-1" });
    if let (Some(frame), Value::Object(fields)) = (frame.as_object_mut(), fields) {
        frame.extend(fields);
    }
    frame
}

fn reply(uuid: &str, text: &str) -> Value {
    json!({
        "type": "assistant",
        "parent_tool_use_id": null,
        "uuid": uuid,
        "message": {
            "id": format!("msg-{uuid}"),
            "model": "claude-opus-5-5",
            "content": [{ "type": "text", "text": text }],
        },
    })
}

fn synthetic(uuid: &str, text: &str) -> Value {
    let mut frame = reply(uuid, text);
    frame["message"]["model"] = json!("<synthetic>");
    frame
}

fn failed_result() -> Value {
    json!({
        "type": "result",
        "subtype": "error_during_execution",
        "is_error": true,
        "errors": ["Overloaded"],
        "uuid": "result-1",
    })
}

fn api_retry(attempt: u64) -> Value {
    system(
        "api_retry",
        json!({
            "uuid": format!("retry-{attempt}"),
            "attempt": attempt,
            "max_retries": 10,
            "retry_delay_ms": 500.7,
            "error_status": 529,
            "error": "overloaded",
        }),
    )
}

#[tokio::test]
async fn a_compaction_runs_to_its_boundary_and_leaves_its_context() {
    let mut harness = started("/compact").await;
    let query = harness.sdk.query(0).unwrap();
    query
        .emit(system(
            "status",
            json!({ "uuid": "c1", "status": "compacting" }),
        ))
        .unwrap();
    query.emit(system(
        "compact_boundary",
        json!({ "uuid": "c2", "compact_metadata": { "trigger": "manual", "pre_tokens": 90_000, "post_tokens": 1_200.4 } }),
    )).unwrap();
    query
        .emit(system(
            "status",
            json!({ "uuid": "c3", "status": null, "compact_result": "success" }),
        ))
        .unwrap();
    // Claude Code echoes `/compact`'s output as its own reply.
    let mut echoed = synthetic("s1", "Compacted.");
    echoed["local_command_source"] = json!("compact");
    query.emit(echoed).unwrap();
    let mut result = success("Compacted.");
    result["local_command"] = json!("compact");
    query.emit(result).unwrap();
    let events = until_terminal(&mut harness.events).await;

    let compactions = items(&events, "compaction");
    assert_eq!(compactions[0]["status"], "running");
    let done = compactions.last().unwrap();
    assert_eq!(done["id"], compactions[0]["id"]);
    assert_eq!(done["status"], "completed");
    assert_eq!(done["title"], "Context compacted");
    assert_eq!(done["beforeTokenCount"], 90_000);
    assert_eq!(done["afterTokenCount"], 1_200);
    // The context the compaction left shows before a request measures it.
    assert!(
        of_type(&events, "provider_turn.updated")
            .iter()
            .any(|event| { event["providerTurn"]["tokenUsage"]["usedTokens"] == 1_200 })
    );
    assert!(items(&events, "assistant_message").is_empty());
    assert_eq!(of_type(&events, "turn.terminal")[0]["status"], "completed");
}

#[tokio::test]
async fn a_compaction_the_turn_ends_inside_fails() {
    let mut harness = started("/compact").await;
    let query = harness.sdk.query(0).unwrap();
    query
        .emit(system(
            "status",
            json!({ "uuid": "c1", "status": "compacting" }),
        ))
        .unwrap();
    query
        .emit(success("Conversation too short to compact."))
        .unwrap();
    let events = until_terminal(&mut harness.events).await;
    let done = *items(&events, "compaction").last().unwrap();
    assert_eq!(done["status"], "failed");
    assert_eq!(done["title"], "Context compaction failed");
    assert_eq!(done["summary"], "Conversation too short to compact.");
}

#[tokio::test]
async fn a_retry_recovers_once_the_api_answers_and_a_failed_turn_carries_it() {
    let mut harness = started("hello").await;
    let query = harness.sdk.query(0).unwrap();
    query.emit(api_retry(1)).unwrap();
    query.emit(api_retry(2)).unwrap();
    query.emit(reply("a1", "Back.")).unwrap();
    query.emit(api_retry(1)).unwrap();
    query.emit(failed_result()).unwrap();
    let events = until_terminal(&mut harness.events).await;

    let retries = items(&events, "error");
    assert_eq!(retries[0]["status"], "running");
    assert_eq!(
        retries[1]["retry"],
        json!({ "attempt": 2, "maxAttempts": 10, "retryDelayMs": 500 })
    );
    // Both attempts share one row, which the reply completes.
    assert_eq!(retries[1]["id"], retries[0]["id"]);
    assert_eq!(retries[1]["startedAt"], retries[0]["startedAt"]);
    assert_eq!(retries[2]["status"], "completed");
    assert_eq!(retries[2]["title"], "Provider recovered");
    // The retry the turn failed in goes on its terminal.
    let terminal = of_type(&events, "turn.terminal")[0];
    assert_eq!(terminal["status"], "failed");
    assert_eq!(terminal["retry"]["attempt"], 1);
    assert!(terminal["retryStartedAt"].is_string());
    assert_eq!(retries.len(), 4);
}

/// The events once the retry budget of `minutes` passed, and not before, up to the turn's end.
async fn after_the_budget(harness: &mut Harness, minutes: u64) -> Vec<Value> {
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(minutes * 60 - 1)).await;
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }
    let goes_on = |turn: &ActiveTurn| turn.retry_budget_failure.is_none();
    assert!(
        harness
            .session
            .lock()
            .active_turn
            .as_ref()
            .is_some_and(goes_on)
    );
    tokio::time::advance(Duration::from_secs(2)).await;
    let mut events = Vec::new();
    loop {
        // Claude never confirms the stop, so tern waits out its own timeouts too.
        let event = tokio::time::timeout(Duration::from_secs(120), harness.events.recv())
            .await
            .expect("the stalled turn ends")
            .expect("the session sends events");
        let SessionEvent::Event { event, .. } = event else {
            continue;
        };
        let terminal = event["type"] == "turn.terminal";
        events.push(event);
        if terminal {
            return events;
        }
    }
}

#[tokio::test]
async fn a_request_nothing_answers_fails_the_turn() {
    fails_unanswered(started("hello").await, 10).await;
}

/// It can be set while the session is open.
#[tokio::test]
async fn a_request_nothing_answers_fails_the_turn_after_as_long_as_the_user_set() {
    let harness = started("hello").await;
    harness.entry.lock().unwrap()[RETRY_MINUTES] = json!(45);
    fails_unanswered(harness, 45).await;
}

async fn fails_unanswered(mut harness: Harness, minutes: u64) {
    harness
        .sdk
        .query(0)
        .unwrap()
        .emit(system(
            "status",
            json!({ "uuid": "s1", "status": "requesting" }),
        ))
        .unwrap();
    // The frame is read before time moves.
    while harness
        .session
        .lock()
        .active_turn
        .as_ref()
        .is_none_or(|turn| turn.unanswered_request.is_none())
    {
        tokio::task::yield_now().await;
    }
    let events = after_the_budget(&mut harness, minutes).await;
    let terminal = of_type(&events, "turn.terminal")[0];
    assert_eq!(terminal["status"], "failed");
    assert_eq!(terminal["failure"]["code"], "claude_request_unanswered");
    let message = terminal["failure"]["message"].as_str().unwrap();
    assert!(
        message.contains(&format!("nothing for {minutes} minutes")),
        "{message}"
    );
    assert!(harness.sdk.query(0).unwrap().sent().unwrap().contains(
        &crate::pipe::fake::Sent::Control(crate::pipe::Control::Interrupt)
    ));
}

#[tokio::test]
async fn a_turn_retrying_past_the_budget_is_stopped_and_fails() {
    let mut harness = started("hello").await;
    harness.sdk.query(0).unwrap().emit(api_retry(1)).unwrap();
    // The retry's row shows before time moves.
    tokio::time::timeout(DEADLINE, async {
        loop {
            let event = harness.events.recv().await;
            if let SessionEvent::Event { event, .. } = event.expect("the session sends events")
                && event["turnItem"]["type"] == "error"
            {
                break;
            }
        }
    })
    .await
    .expect("the retry's row shows");
    let events = after_the_budget(&mut harness, 10).await;
    let terminal = of_type(&events, "turn.terminal")[0];
    assert_eq!(terminal["status"], "failed");
    assert_eq!(terminal["failure"]["retryable"], false);
    assert_eq!(terminal["retry"]["attempt"], 1);
}

#[tokio::test]
async fn warnings_show_and_a_stop_hooks_passive_note_does_not() {
    let mut harness = started("hello").await;
    let query = harness.sdk.query(0).unwrap();
    query
        .emit(system(
            "informational",
            json!({ "uuid": "n1", "level": "warning", "content": "Disk almost full" }),
        ))
        .unwrap();
    query
        .emit(system(
            "informational",
            json!({ "uuid": "n2", "level": "notice", "content": "Stop says: lint passed" }),
        ))
        .unwrap();
    query
        .emit(system(
            "informational",
            json!({ "uuid": "n3", "level": "info", "content": "Loaded settings" }),
        ))
        .unwrap();
    query.emit(success("Disk almost full")).unwrap();
    let events = until_terminal(&mut harness.events).await;
    let notices = items(&events, "system_notice");
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0]["message"], "Disk almost full");
    // A result repeating a notice is not a reply.
    assert!(items(&events, "assistant_message").is_empty());
}

#[tokio::test]
async fn an_mcp_server_needing_a_sign_in_is_announced_once_with_the_result() {
    let mut harness = started("hello").await;
    harness
        .sdk
        .answer_control(
            "mcpServerStatus",
            Ok(json!([
                { "name": "linear", "status": "needs-auth", "scope": "user" },
                { "name": "claude.ai Gmail", "status": "needs-auth", "scope": "claudeai" },
            ])),
        )
        .unwrap();
    let query = harness.sdk.query(0).unwrap();
    query
        .emit(system(
            "init",
            json!({ "mcp_servers": [{ "name": "linear", "status": "pending" }] }),
        ))
        .unwrap();
    query.emit(success("Done.")).unwrap();
    let events = until_terminal(&mut harness.events).await;
    let notices = items(&events, "system_notice");
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0]["title"], "MCP server linear needs a sign-in");
    assert_eq!(notices[0]["mcpSignIn"], json!({ "server": "linear" }));

    harness
        .session
        .start_turn(turn_input("a2", "again"))
        .await
        .unwrap();
    let query = harness.sdk.query(0).unwrap();
    query.wait_sent(2).await.unwrap();
    query.emit(success("Done again.")).unwrap();
    let events = until_terminal(&mut harness.events).await;
    assert!(items(&events, "system_notice").is_empty());
}

#[tokio::test]
async fn a_goal_claude_worked_under_completes_with_the_turn() {
    let mut harness = started("/goal ship it").await;
    let query = harness.sdk.query(0).unwrap();
    query.emit(synthetic("g1", "Goal set: ship it")).unwrap();
    query.emit(reply("a1", "Shipped.")).unwrap();
    query.emit(success("Shipped.")).unwrap();
    let events = until_terminal(&mut harness.events).await;
    // The acknowledgement is the goal's row, not a reply.
    let replies = items(&events, "assistant_message");
    assert_eq!(replies.len(), 1);
    assert_eq!(replies[0]["text"], "Shipped.");
    let threads = of_type(&events, "provider_thread.updated");
    assert_eq!(
        threads.last().unwrap()["providerThread"]["goal"],
        json!({ "objective": "ship it", "status": "complete", "checks": 0 })
    );
}

#[tokio::test]
async fn a_stop_hook_that_continues_the_turn_is_shown() {
    let mut harness = started("hello").await;
    let query = harness.sdk.query(0).unwrap();
    query.emit(reply("a1", "Done.")).unwrap();
    query
        .emit(json!({
            "type": "user",
            "parent_tool_use_id": null,
            "isSynthetic": true,
            "uuid": "hook-1",
            "message": { "role": "user", "content": "Stop hook feedback:\nRun the tests first. " },
        }))
        .unwrap();
    query.emit(success("Done.")).unwrap();
    let events = until_terminal(&mut harness.events).await;
    let notes = items(&events, "notification");
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0]["detail"], "Run the tests first.");
    assert_eq!(notes[0]["source"], json!({ "kind": "system" }));
}
