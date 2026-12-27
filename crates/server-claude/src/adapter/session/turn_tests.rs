//! Turns on a scripted SDK: what tern sends Claude and what it makes of Claude's frames.

use std::time::Duration;

use serde_json::{Value, json};
use tern_server_provider::event::SessionEvent;
use tern_server_provider::instructions::orchestration::tern_orchestration_instructions;
use tokio::sync::mpsc;

use super::tests::{Harness, harness, harness_with_tern_mcp};
use crate::pipe::fake::{Hang, Sent};
use crate::pipe::{Control, QueryEnd, QueryFailure};

pub(super) fn turn_input(attempt: &str, text: &str) -> Value {
    json!({
        "threadId": "thread-1",
        "runId": format!("run-{attempt}"),
        "attemptId": attempt,
        "runOrdinal": 1,
        "rootNodeId": "node-root",
        "providerTurnOrdinal": 1,
        "providerThread": {
            "id": "provider-thread-1",
            "nativeThreadRef": { "driver": "claudeAgent", "nativeId": "native-1", "strength": "strong" },
            "nativeConversationHeadRef": null,
        },
        "appThread": { "title": "Fix the build", "lineage": {} },
        "runtimePolicy": { "cwd": "/work", "runtimeMode": "full-access", "sandboxPolicy": { "type": "workspaceWrite" } },
        "modelSelection": { "instanceId": "claudeAgent", "model": "claude-opus-5-5" },
        "message": { "text": text, "attachments": [], "createdBy": "user", "creationSource": "user" },
    })
}

/// A wait that takes this long fails its test.
const DEADLINE: Duration = Duration::from_secs(60);

/// The events up to and including the turn's terminal one.
pub(super) async fn until_terminal(events: &mut mpsc::Receiver<SessionEvent>) -> Vec<Value> {
    let mut seen = Vec::new();
    loop {
        let event = tokio::time::timeout(Duration::from_secs(5), events.recv())
            .await
            .expect("the turn ends")
            .expect("the session sends events");
        let SessionEvent::Event { event, .. } = event else {
            continue;
        };
        let terminal = event["type"] == "turn.terminal";
        seen.push(event);
        if terminal {
            return seen;
        }
    }
}

pub(super) fn of_type<'a>(events: &'a [Value], kind: &str) -> Vec<&'a Value> {
    events
        .iter()
        .filter(|event| event["type"] == kind)
        .collect()
}

/// The prompt tern sent the query.
pub(super) async fn prompt(harness: &Harness, query: usize) -> Value {
    let query = harness.sdk.query(query).unwrap();
    let sent = tokio::time::timeout(DEADLINE, query.wait_sent(1))
        .await
        .expect("tern sends the prompt")
        .unwrap();
    match &sent[0] {
        Sent::Input(message) => message.clone(),
        other => panic!("a prompt, not {other:?}"),
    }
}

fn stream(event: Value) -> Value {
    json!({ "type": "stream_event", "parent_tool_use_id": null, "event": event })
}

pub(super) fn success(text: &str) -> Value {
    json!({
        "type": "result",
        "subtype": "success",
        "is_error": false,
        "result": text,
        "uuid": "result-1",
        "usage": { "input_tokens": 10, "output_tokens": 5 },
    })
}

#[tokio::test]
async fn a_streamed_reply_completes_with_the_turn() {
    let mut harness = harness();
    harness
        .session
        .start_turn(turn_input("a1", "fix it"))
        .await
        .unwrap();
    let sent = prompt(&harness, 0).await;
    assert_eq!(sent["message"]["content"], "fix it");
    let query = harness.sdk.query(0).unwrap();
    query
        .emit(stream(
            json!({ "type": "message_start", "message": { "id": "msg-1", "usage": {} } }),
        ))
        .unwrap();
    query.emit(stream(json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "text", "text": "" } }))).unwrap();
    query.emit(stream(json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "text_delta", "text": "Fixed " } }))).unwrap();
    query.emit(stream(json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "text_delta", "text": "it." } }))).unwrap();
    query
        .emit(stream(json!({ "type": "content_block_stop", "index": 0 })))
        .unwrap();
    query.emit(json!({
        "type": "assistant",
        "uuid": "assistant-1",
        "parent_tool_use_id": null,
        "message": { "id": "msg-1", "model": "claude-opus-5-5", "content": [{ "type": "text", "text": "Fixed it." }] },
    })).unwrap();
    query.emit(success("Fixed it.")).unwrap();
    let events = until_terminal(&mut harness.events).await;

    let messages = of_type(&events, "message.updated");
    let last = messages.last().expect("the reply");
    assert_eq!(last["message"]["text"], "Fixed it.");
    assert_eq!(last["message"]["streaming"], false);
    // The snapshot's text was streamed, so it is not sent again under its uuid.
    assert!(
        messages
            .iter()
            .all(|message| message["message"]["text"] != "Fixed it."
                || message["message"]["id"] == last["message"]["id"])
    );
    let turns = of_type(&events, "provider_turn.updated");
    assert_eq!(turns.first().unwrap()["providerTurn"]["status"], "running");
    let done = turns.last().unwrap();
    assert_eq!(done["providerTurn"]["status"], "completed");
    assert_eq!(
        done["providerTurn"]["nativeTurnRef"]["nativeId"],
        "assistant-1"
    );
    let terminal = events.last().unwrap();
    assert_eq!(terminal["status"], "completed");
    assert_eq!(terminal["failure"], Value::Null);
    let thread = of_type(&events, "provider_thread.updated");
    assert_eq!(thread.last().unwrap()["providerThread"]["status"], "active");
}

#[tokio::test]
async fn a_result_stands_in_for_a_reply_no_message_carried() {
    let mut harness = harness();
    harness
        .session
        .start_turn(turn_input("a1", "hello"))
        .await
        .unwrap();
    prompt(&harness, 0).await;
    harness
        .sdk
        .query(0)
        .unwrap()
        .emit(success("Hello there."))
        .unwrap();
    let events = until_terminal(&mut harness.events).await;
    let messages = of_type(&events, "message.updated");
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0]["message"]["text"], "Hello there.");
}

#[tokio::test]
async fn the_next_turn_reuses_the_query_and_switches_its_model_live() {
    let mut harness = harness();
    harness
        .session
        .start_turn(turn_input("a1", "one"))
        .await
        .unwrap();
    prompt(&harness, 0).await;
    harness.sdk.query(0).unwrap().emit(success("1")).unwrap();
    until_terminal(&mut harness.events).await;

    let mut second = turn_input("a2", "two");
    second["providerTurnOrdinal"] = json!(2);
    harness.session.start_turn(second).await.unwrap();
    let sent = harness.sdk.query(0).unwrap().wait_sent(2).await.unwrap();
    assert!(matches!(&sent[1], Sent::Input(message) if message["message"]["content"] == "two"));
    assert_eq!(harness.sdk.started().unwrap(), 1);
    harness.sdk.query(0).unwrap().emit(success("2")).unwrap();
    until_terminal(&mut harness.events).await;

    // A model the running query can switch to applies to it.
    let mut third = turn_input("a3", "three");
    third["providerTurnOrdinal"] = json!(3);
    third["modelSelection"]["model"] = json!("claude-sonnet-5-5");
    harness.session.start_turn(third).await.unwrap();
    assert_eq!(harness.sdk.started().unwrap(), 1);
    let sent = harness.sdk.query(0).unwrap().wait_sent(5).await.unwrap();
    assert_eq!(
        sent[2],
        Sent::Control(Control::SetModel("claude-sonnet-5-5".into()))
    );
    assert!(matches!(
        &sent[3],
        Sent::Control(Control::ApplyFlagSettings(_))
    ));
    assert!(matches!(&sent[4], Sent::Input(message) if message["message"]["content"] == "three"));
    harness.sdk.query(0).unwrap().emit(success("3")).unwrap();
    until_terminal(&mut harness.events).await;

    // Thinking needs a new process.
    let mut fourth = turn_input("a4", "four");
    fourth["providerTurnOrdinal"] = json!(4);
    fourth["modelSelection"]["model"] = json!("claude-sonnet-5-5");
    fourth["modelSelection"]["options"] = json!([{ "id": "thinking", "value": true }]);
    harness.session.start_turn(fourth).await.unwrap();
    assert_eq!(harness.sdk.started().unwrap(), 2);
    // The old query was closed, and the new one resumes the session.
    assert!(
        harness
            .sdk
            .query(0)
            .unwrap()
            .sent()
            .unwrap()
            .contains(&Sent::Close { kill: false })
    );
    assert_eq!(
        harness.sdk.query(1).unwrap().start().unwrap().options["resume"],
        "native-1"
    );
    prompt(&harness, 1).await;
}

#[tokio::test]
async fn a_new_home_applies_from_the_next_turn() {
    let mut harness = harness();
    harness
        .session
        .start_turn(turn_input("a1", "one"))
        .await
        .unwrap();
    prompt(&harness, 0).await;
    // Switching Claude accounts moves the instance to another folder while
    // the turn runs, which finishes on the query it started on.
    let folder = harness
        .home
        .path()
        .join("claude-profiles")
        .join("account-1");
    let (before, after) = (
        harness.home.path().join(".claude").display().to_string(),
        folder.display().to_string(),
    );
    *harness.entry.lock().unwrap() =
        json!({ "driver": "claudeAgent", "config": { "homePath": folder.display().to_string() } });
    assert!(
        harness
            .sdk
            .query(0)
            .unwrap()
            .sent()
            .unwrap()
            .iter()
            .all(|sent| !matches!(sent, Sent::Close { .. }))
    );
    // The folder it runs in is taken until it ends, though the settings name another.
    assert!(harness.works_in(&before) && !harness.works_in(&after));
    // The limits it still reports are the account's it left.
    let limit = json!({
        "type": "rate_limit_event",
        "rate_limit_info": { "status": "rejected", "rateLimitType": "five_hour", "utilization": 1.0, "resetsAt": 1_796_000_000 },
    });
    harness.sdk.query(0).unwrap().emit(limit.clone()).unwrap();
    harness.sdk.query(0).unwrap().emit(success("1")).unwrap();
    until_terminal(&mut harness.events).await;
    assert_eq!(harness.sdk.started().unwrap(), 1);
    assert!(harness.reports.lock().unwrap().is_empty());
    assert!(!harness.works_in(&before));

    // The next turn launches Claude Code in the new folder, resuming the
    // session there.
    let mut second = turn_input("a2", "two");
    second["providerTurnOrdinal"] = json!(2);
    harness.session.start_turn(second).await.unwrap();
    assert_eq!(harness.sdk.started().unwrap(), 2);
    assert!(
        harness
            .sdk
            .query(0)
            .unwrap()
            .sent()
            .unwrap()
            .contains(&Sent::Close { kill: false })
    );
    assert!(harness.works_in(&after) && !harness.works_in(&before));
    let start = harness.sdk.query(1).unwrap().start().unwrap();
    assert_eq!(start.options["resume"], "native-1");
    assert_eq!(
        start.options["env"]["CLAUDE_CONFIG_DIR"],
        folder.display().to_string()
    );
    prompt(&harness, 1).await;
    harness.sdk.query(1).unwrap().emit(limit).unwrap();
    harness.sdk.query(1).unwrap().emit(success("2")).unwrap();
    until_terminal(&mut harness.events).await;
    assert_eq!(harness.reports.lock().unwrap().len(), 1);

    // The same home again keeps the query.
    let mut third = turn_input("a3", "three");
    third["providerTurnOrdinal"] = json!(3);
    harness.session.start_turn(third).await.unwrap();
    assert_eq!(harness.sdk.started().unwrap(), 2);
}

#[tokio::test]
async fn a_second_turn_waits_for_the_first() {
    let harness = harness();
    harness
        .session
        .start_turn(turn_input("a1", "one"))
        .await
        .unwrap();
    let error = harness
        .session
        .start_turn(turn_input("a2", "two"))
        .await
        .unwrap_err();
    // It names the turn that runs, not the one refused.
    let running = error.running_turn().expect("the running turn");
    assert_eq!(running.run_id, "run-a1");
    assert_eq!(running.attempt_id, "a1");
    let active = harness
        .session
        .lock()
        .active_turn
        .as_ref()
        .unwrap()
        .provider_turn_id
        .clone();
    assert_eq!(running.provider_turn_id, active);
    let tern_server_provider::AdapterError::Failed(failure) = error else {
        panic!("a failure");
    };
    let data = failure.data.unwrap();
    assert_eq!(data["_tag"], "ProviderAdapterTurnStartError");
    assert_eq!(data["cause"]["reason"], "previous_turn_active");
}

#[tokio::test]
async fn a_query_that_exits_fails_its_turn_but_a_stop_interrupts_it() {
    let mut harness = harness();
    harness
        .session
        .start_turn(turn_input("a1", "one"))
        .await
        .unwrap();
    prompt(&harness, 0).await;
    harness
        .sdk
        .query(0)
        .unwrap()
        .emit(json!({ "type": "system", "subtype": "init", "session_id": "native-1" }))
        .unwrap();
    harness
        .sdk
        .query(0)
        .unwrap()
        .end(QueryEnd {
            error: Some(QueryFailure {
                message: "Claude Code process exited with code 1".into(),
                error_class: Some("process_exited_nonzero".into()),
                telemetry_message: Some("Claude Code process exited with code 1".into()),
            }),
            stderr: None,
        })
        .unwrap();
    let events = until_terminal(&mut harness.events).await;
    let terminal = events.last().unwrap();
    assert_eq!(terminal["status"], "failed");
    assert_eq!(terminal["failure"]["class"], "transport_error");
    assert_eq!(terminal["failure"]["code"], "process_exited_nonzero");
    assert_eq!(
        terminal["failure"]["message"],
        "Claude Code process exited with code 1."
    );

    let mut second = turn_input("a2", "two");
    second["providerTurnOrdinal"] = json!(2);
    harness.session.start_turn(second).await.unwrap();
    prompt(&harness, 1).await;
    let provider_turn_id = tern_server_provider::ids::provider_turn("claudeAgent", "turn:a2");
    harness
        .session
        .interrupt_turn(json!({
            "providerThread": { "id": "provider-thread-1" },
            "providerTurnId": provider_turn_id,
        }))
        .await
        .unwrap();
    let sent = harness.sdk.query(1).unwrap().sent().unwrap();
    assert!(sent.contains(&Sent::Control(Control::Interrupt)));
    let events = until_terminal(&mut harness.events).await;
    assert_eq!(events.last().unwrap()["status"], "interrupted");
}

/// A Stop of a turn whose query hangs: what the query was sent and the turn's end, once the next
/// turn started on a query of its own.
async fn stop_hanging(hang: Hang) -> (Vec<Sent>, Value) {
    let mut harness = harness();
    harness
        .session
        .start_turn(turn_input("a1", "one"))
        .await
        .unwrap();
    prompt(&harness, 0).await;
    let query = harness.sdk.query(0).unwrap();
    query.hang(hang).unwrap();
    // Time is tokio's from here on, so the Stop's timeouts pass at once: the fake starts no
    // program, whose output Windows would read with a blocking task that holds the clock.
    tokio::time::pause();
    let stopping = harness.session.interrupt_turn(json!({
        "providerThread": { "id": "provider-thread-1" },
        "providerTurnId": tern_server_provider::ids::provider_turn("claudeAgent", "turn:a1"),
    }));
    tokio::time::timeout(DEADLINE, stopping)
        .await
        .expect("a Stop ends")
        .expect("a Stop ends the turn whatever Claude does");
    tokio::time::resume();
    let events = until_terminal(&mut harness.events).await;
    assert!(harness.session.lock().active_turn.is_none());

    let mut second = turn_input("a2", "two");
    second["providerTurnOrdinal"] = json!(2);
    harness
        .session
        .start_turn(second)
        .await
        .expect("the next turn starts");
    let start = harness.sdk.query(1).unwrap().start().unwrap();
    assert_eq!(start.options["resume"], "native-1");
    // What the stopped query still sends is not the new turn's.
    let _ = query.emit(success("late"));
    prompt(&harness, 1).await;
    harness.sdk.query(1).unwrap().emit(success("2")).unwrap();
    let next = until_terminal(&mut harness.events).await;
    assert_eq!(next.last().unwrap()["status"], "completed");
    assert_eq!(of_type(&next, "message.updated")[0]["message"]["text"], "2");
    (query.sent().unwrap(), events.last().unwrap().clone())
}

#[tokio::test]
async fn a_stop_claude_does_not_confirm_kills_it_and_the_next_turn_starts() {
    let (sent, terminal) = stop_hanging(Hang::UntilKilled).await;
    assert_eq!(terminal["status"], "interrupted");
    assert_eq!(
        sent[1..],
        [
            Sent::Control(Control::Interrupt),
            Sent::Close { kill: true }
        ]
    );
}

#[tokio::test]
async fn a_stop_ends_the_turn_even_when_the_kill_is_not_confirmed() {
    let (sent, terminal) = stop_hanging(Hang::Forever).await;
    assert_eq!(terminal["status"], "interrupted");
    assert_eq!(sent.last(), Some(&Sent::Close { kill: true }));
}

#[tokio::test]
async fn a_stop_closes_a_claude_that_refuses_the_interrupt() {
    let mut harness = harness();
    harness
        .session
        .start_turn(turn_input("a1", "one"))
        .await
        .unwrap();
    prompt(&harness, 0).await;
    let refused = crate::pipe::SdkError::Failed {
        method: "query.control",
        message: "no".into(),
    };
    harness
        .sdk
        .answer_control("interrupt", Err(refused))
        .unwrap();
    harness
        .session
        .interrupt_turn(json!({
            "providerThread": { "id": "provider-thread-1" },
            "providerTurnId": tern_server_provider::ids::provider_turn("claudeAgent", "turn:a1"),
        }))
        .await
        .unwrap();
    let events = until_terminal(&mut harness.events).await;
    assert_eq!(events.last().unwrap()["status"], "interrupted");
    let sent = harness.sdk.query(0).unwrap().sent().unwrap();
    assert_eq!(sent.last(), Some(&Sent::Close { kill: false }));
}

/// Claude Code's exit when it does not have the session it was told to resume.
fn conversation_not_found() -> QueryEnd {
    QueryEnd {
        error: Some(QueryFailure {
            message: "Claude Code process exited with code 1".into(),
            error_class: Some("process_exited_nonzero".into()),
            telemetry_message: Some("Claude Code process exited with code 1".into()),
        }),
        stderr: Some("No conversation found with session ID: native-1".into()),
    }
}

/// The next turn cannot resume the thread as the failed one left it, so the server hands it over.
async fn starts_anew(harness: &Harness, provider_thread: &Value) -> bool {
    let input = json!({ "providerThread": provider_thread });
    harness.session.resume_thread(input).await.is_err()
}

#[tokio::test]
async fn a_conversation_gone_before_the_turn_opens_says_so_and_is_not_resumed_again() {
    let harness = harness();
    harness
        .sdk
        .end_next_query(conversation_not_found())
        .unwrap();
    let mut input = turn_input("a1", "go on");
    input["nativeThreadHasTurns"] = json!(true);
    let error = harness.session.start_turn(input.clone()).await.unwrap_err();
    let start = harness.sdk.query(0).unwrap().start().unwrap();
    assert_eq!(start.options["resume"], "native-1");
    let data = error.data().unwrap();
    assert_eq!(data["_tag"], "ProviderAdapterTurnStartError");
    let cause = &data["cause"]["cause"];
    assert_eq!(cause["_tag"], "ClaudeConversationNotFoundError", "{data}");
    let message = data["providerFailure"]["message"].as_str().unwrap();
    assert!(
        message.contains("could not find this conversation"),
        "{message}"
    );
    assert!(starts_anew(&harness, &input["providerThread"]).await);
}

#[tokio::test]
async fn a_conversation_gone_during_the_turn_breaks_the_thread() {
    let mut harness = harness();
    let mut input = turn_input("a1", "go on");
    input["nativeThreadHasTurns"] = json!(true);
    harness.session.start_turn(input).await.unwrap();
    let query = harness.sdk.query(0).unwrap();
    query.end(conversation_not_found()).unwrap();
    let events = until_terminal(&mut harness.events).await;
    let terminal = events.last().unwrap();
    assert_eq!(terminal["status"], "failed");
    assert_eq!(terminal["threadDisposition"], "broken");
    let message = terminal["failure"]["message"].as_str().unwrap();
    assert!(
        message.contains("could not find this conversation"),
        "{message}"
    );
    let threads = of_type(&events, "provider_thread.updated");
    let thread = &threads.last().unwrap()["providerThread"];
    assert_eq!(thread["status"], "error");
    assert!(starts_anew(&harness, thread).await);
}

#[tokio::test]
async fn an_interrupt_for_an_older_turn_serializes_with_start_and_leaves_the_current_query_open() {
    let mut harness = harness();
    harness
        .session
        .start_turn(turn_input("new", "Current request"))
        .await
        .unwrap();
    prompt(&harness, 0).await;

    let starting = harness.session.transition.lock().await;
    let request = harness.session.interrupt_turn(json!({
        "providerThread": { "id": "provider-thread-1" },
        "providerTurnId": tern_server_provider::ids::provider_turn("claudeAgent", "turn:old"),
        "requestRuntimeRestart": true,
        "requireActiveTurn": true,
    }));
    tokio::pin!(request);
    tokio::select! {
        biased;
        result = &mut request => panic!("interrupt bypassed the start permit: {result:?}"),
        () = std::future::ready(()) => {}
    }
    drop(starting);
    request.await.unwrap();
    let query = harness.sdk.query(0).unwrap();
    assert!(
        !query
            .sent()
            .unwrap()
            .contains(&Sent::Control(Control::Interrupt))
    );
    query.emit(success("Still running")).unwrap();
    let terminal = until_terminal(&mut harness.events).await;
    assert_eq!(terminal.last().unwrap()["status"], "completed");
}

#[tokio::test]
async fn a_usage_limit_fails_the_turn_until_its_reset() {
    let mut harness = harness();
    harness
        .session
        .start_turn(turn_input("a1", "one"))
        .await
        .unwrap();
    prompt(&harness, 0).await;
    let query = harness.sdk.query(0).unwrap();
    query.emit(json!({
        "type": "rate_limit_event",
        "rate_limit_info": { "status": "rejected", "rateLimitType": "five_hour", "resetsAt": 1_900_000_000 },
    })).unwrap();
    query
        .emit(json!({
            "type": "result",
            "subtype": "success",
            "is_error": true,
            "result": "You've hit your limit",
            "uuid": "result-1",
            "api_error_status": 429,
        }))
        .unwrap();
    let events = until_terminal(&mut harness.events).await;
    let terminal = events.last().unwrap();
    assert_eq!(terminal["status"], "failed");
    assert_eq!(terminal["failure"]["class"], "usage_limit");
    assert_eq!(terminal["failure"]["resetAt"], "2030-03-17T17:46:40.000Z");
}

#[tokio::test]
async fn a_streamed_overage_bucket_takes_the_name_the_registry_read() {
    let mut harness = harness();
    harness
        .session
        .start_turn(turn_input("a1", "one"))
        .await
        .unwrap();
    prompt(&harness, 0).await;
    let query = harness.sdk.query(0).unwrap();
    query.emit(json!({
        "type": "rate_limit_event",
        "rate_limit_info": { "rateLimitType": "seven_day_overage_included", "utilization": 0.5 },
    })).unwrap();
    query.emit(success("done")).unwrap();
    until_terminal(&mut harness.events).await;
    let reports = harness.reports.lock().unwrap().clone();
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0]["windows"][0]["id"], "seven_day_opus_5_5");
    assert_eq!(reports[0]["windows"][0]["usedPercent"], 50);
}

#[tokio::test]
async fn a_sign_out_on_the_default_home_fails_the_turn_with_its_guidance() {
    let mut harness = harness();
    harness
        .session
        .start_turn(turn_input("a1", "one"))
        .await
        .unwrap();
    prompt(&harness, 0).await;
    let query = harness.sdk.query(0).unwrap();
    query.emit(json!({
        "type": "assistant",
        "uuid": "assistant-1",
        "parent_tool_use_id": null,
        "error": "authentication_failed",
        "message": { "id": "msg-1", "model": "<synthetic>", "content": [{ "type": "text", "text": "Not logged in" }] },
    })).unwrap();
    query
        .emit(json!({
            "type": "result",
            "subtype": "success",
            "is_error": true,
            "result": "Not logged in",
            "uuid": "result-1",
        }))
        .unwrap();
    let events = until_terminal(&mut harness.events).await;
    let terminal = events.last().unwrap();
    assert_eq!(terminal["status"], "failed");
    let message = terminal["failure"]["message"].as_str().unwrap();
    assert!(message.starts_with("Claude could not authenticate."));
    assert!(!message.contains("CLAUDE_CONFIG_DIR"));
}

#[tokio::test]
async fn a_resume_without_an_environment_reads_the_default_home() {
    let harness = harness();
    let mut input = turn_input("a1", "");
    input["resume"] = json!(true);
    input["providerTurnOrdinal"] = json!(2);
    harness.session.start_turn(input).await.unwrap();
    let calls = harness.sdk.history_calls().unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].1.config_dir, None);
}

#[tokio::test]
async fn only_a_workflow_step_is_told_to_use_claudes_own_subagents() {
    for (lineage, native) in [(json!({}), false), (json!({ "workflowStep": true }), true)] {
        let harness = harness_with_tern_mcp();
        let mut input = turn_input("a1", "fix it");
        input["appThread"]["lineage"] = lineage;
        harness.session.start_turn(input).await.unwrap();
        let start = harness.sdk.query(0).unwrap().start().unwrap();
        let append = start.options["systemPrompt"]["append"].as_str().unwrap();
        assert!(append.contains(tern_orchestration_instructions(native)));
    }
}
