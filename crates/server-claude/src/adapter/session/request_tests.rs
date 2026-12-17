//! What Claude asks of the person on a scripted SDK: the cards tern shows, and what each answer
//! tells Claude.

use std::time::Duration;

use serde_json::{Value, json};
use tern_server_provider::event::SessionEvent;
use tokio::sync::mpsc;

use super::tests::{Harness, harness};
use super::turn_tests::{prompt, turn_input};

/// A turn that asks before each action.
async fn asking_turn(harness: &Harness) {
    let mut input = turn_input("a1", "clean up");
    input["runtimePolicy"]["runtimeMode"] = json!("approval-required");
    // A card is answered through the session that showed it.
    input["providerThread"]["providerSessionId"] = json!("provider-session:claude");
    harness.session.start_turn(input).await.unwrap();
    prompt(harness, 0).await;
}

/// Events until one of `kind` whose request or item has `status`.
async fn until(events: &mut mpsc::Receiver<SessionEvent>, kind: &str, status: &str) -> Vec<Value> {
    let mut seen = Vec::new();
    loop {
        let event = tokio::time::timeout(Duration::from_secs(5), events.recv())
            .await
            .expect("the event comes")
            .expect("the session sends events");
        let SessionEvent::Event { event, .. } = event else {
            continue;
        };
        let body = event
            .get("runtimeRequest")
            .or_else(|| event.get("turnItem"))
            .cloned()
            .unwrap_or_default();
        let found = event["type"] == kind && body["status"] == status;
        seen.push(event);
        if found {
            return seen;
        }
    }
}

fn request_id(events: &[Value]) -> String {
    events
        .iter()
        .rev()
        .find(|event| event["type"] == "runtime_request.updated")
        .and_then(|event| event["runtimeRequest"]["id"].as_str())
        .expect("a request")
        .to_owned()
}

fn card(events: &[Value]) -> Value {
    events
        .iter()
        .rev()
        .find(|event| {
            event["type"] == "turn_item.updated"
                && matches!(
                    event["turnItem"]["type"].as_str(),
                    Some("approval_request" | "user_input_request")
                )
        })
        .map(|event| event["turnItem"].clone())
        .expect("a card")
}

#[tokio::test]
async fn an_approved_command_runs_and_a_declined_one_carries_the_reason() {
    let mut harness = harness();
    asking_turn(&harness).await;
    let callbacks = harness.sdk.query(0).unwrap().callbacks().unwrap();

    let asked = tokio::spawn(callbacks.can_use_tool(json!({
        "toolName": "Bash",
        "input": { "command": "rm -rf target" },
        "options": { "toolUseID": "tool-1", "title": "Run rm", "decisionReason": "Run rm" },
    })));
    let events = until(&mut harness.events, "turn_item.updated", "waiting").await;
    let request = request_id(&events);
    let shown = card(&events);
    assert_eq!(shown["requestKind"], "command");
    // The person approves the command itself, not Claude's summary of it.
    assert_eq!(shown["prompt"], "rm -rf target");
    assert!(shown.get("reason").is_some_and(|reason| reason == "Run rm"));
    harness
        .session
        .respond(json!({ "requestId": request, "decision": "accept" }))
        .unwrap();
    let answer = asked.await.unwrap().unwrap();
    assert_eq!(answer["behavior"], "allow");
    assert_eq!(
        answer["updatedInput"],
        json!({ "command": "rm -rf target" })
    );
    assert_eq!(answer["decisionClassification"], "user_temporary");

    let asked = tokio::spawn(callbacks.can_use_tool(json!({
        "toolName": "Edit",
        "input": { "file_path": "/work/a.rs" },
        "options": { "toolUseID": "tool-2" },
    })));
    let events = until(&mut harness.events, "runtime_request.updated", "pending").await;
    let request = request_id(&events);
    // A decision is required for an approval.
    assert!(
        harness
            .session
            .respond(json!({ "requestId": request }))
            .is_err()
    );
    harness
        .session
        .respond(
            json!({ "requestId": request, "decision": "decline", "feedback": " use git clean " }),
        )
        .unwrap();
    let answer = asked.await.unwrap().unwrap();
    assert_eq!(answer["behavior"], "deny");
    assert_eq!(
        answer["message"],
        "The user declined this tool call and said:\nuse git clean"
    );
    // Answered once, the request is gone.
    let again = harness
        .session
        .respond(json!({ "requestId": request, "decision": "accept" }))
        .unwrap_err();
    let tern_server_provider::AdapterError::Failed(failure) = again else {
        panic!("a failure");
    };
    assert_eq!(
        failure.data.unwrap()["_tag"],
        "ProviderAdapterRuntimeRequestResponseError"
    );
}

#[tokio::test]
async fn an_approval_names_only_a_tool_of_terns_own() {
    let mut harness = harness();
    asking_turn(&harness).await;
    let callbacks = harness.sdk.query(0).unwrap().callbacks().unwrap();
    for (index, (name, own)) in [
        ("mcp__tern__tern_thread_send", Some("tern.tern_thread_send")),
        ("mcp__notion__tern_thread_send", None),
        ("mcp__tern__tern_thread_frobnicate", None),
    ]
    .into_iter()
    .enumerate()
    {
        let asked = tokio::spawn(callbacks.can_use_tool(json!({
            "toolName": name,
            "input": { "message": "hi" },
            "options": { "toolUseID": format!("tool-{index}"), "title": "Claude's own words" },
        })));
        let events = until(&mut harness.events, "runtime_request.updated", "pending").await;
        let request = request_id(&events);
        let events = until(&mut harness.events, "turn_item.updated", "waiting").await;
        let shown = card(&events);
        assert_eq!(shown["prompt"], "Claude's own words");
        assert_eq!(shown["toolName"].as_str(), own, "{name}");
        harness
            .session
            .respond(json!({ "requestId": request, "decision": "accept" }))
            .unwrap();
        asked.await.unwrap().unwrap();
    }
}

#[tokio::test]
async fn a_request_claude_withdraws_closes_its_card() {
    let mut harness = harness();
    asking_turn(&harness).await;
    let callbacks = harness.sdk.query(0).unwrap().callbacks().unwrap();
    let asked = tokio::spawn(callbacks.can_use_tool(json!({
        "toolName": "Bash",
        "input": { "command": "make" },
        "options": { "toolUseID": "tool-1" },
    })));
    let events = until(&mut harness.events, "runtime_request.updated", "pending").await;
    let request = request_id(&events);
    // The SDK aborts the callback, and the Node program cancels the call.
    asked.abort();
    let events = until(&mut harness.events, "turn_item.updated", "cancelled").await;
    assert!(events.iter().any(|event| {
        event["type"] == "runtime_request.updated"
            && event["runtimeRequest"]["id"] == request
            && event["runtimeRequest"]["status"] == "cancelled"
    }));
    assert!(
        harness
            .session
            .respond(json!({ "requestId": request, "decision": "accept" }))
            .is_err()
    );
}

#[tokio::test]
async fn a_question_returns_the_answers_as_claude_reads_them() {
    let mut harness = harness();
    asking_turn(&harness).await;
    let callbacks = harness.sdk.query(0).unwrap().callbacks().unwrap();
    let questions = json!([
        { "question": "Which files?", "header": "Files", "multiSelect": true,
          "options": [{ "label": "src" }, { "label": "tests", "description": "The tests" }] },
        { "question": "  ", "options": [] },
    ]);
    let asked = tokio::spawn(callbacks.can_use_tool(json!({
        "toolName": "AskUserQuestion",
        "input": { "questions": questions },
        "options": { "toolUseID": "tool-1" },
    })));
    let events = until(&mut harness.events, "turn_item.updated", "waiting").await;
    let shown = card(&events);
    assert_eq!(shown["type"], "user_input_request");
    assert_eq!(
        shown["questions"],
        json!([{
            "id": "Which files?", "header": "Files", "question": "Which files?",
            "options": [
                { "label": "src", "description": "src" },
                { "label": "tests", "description": "The tests" },
            ],
            "multiSelect": true,
        }])
    );
    harness
        .session
        .respond(json!({
            "requestId": request_id(&events),
            "answers": { "Which files?": ["src", "tests"] },
        }))
        .unwrap();
    let answer = asked.await.unwrap().unwrap();
    assert_eq!(answer["behavior"], "allow");
    assert_eq!(answer["updatedInput"]["questions"], questions);
    assert_eq!(
        answer["updatedInput"]["answers"],
        json!({ "Which files?": "src, tests" })
    );
}

#[tokio::test]
async fn an_mcp_grant_for_the_session_answers_the_same_request_again() {
    let mut harness = harness();
    asking_turn(&harness).await;
    let callbacks = harness.sdk.query(0).unwrap().callbacks().unwrap();
    let request = json!({
        "serverName": "computer-use",
        "message": "Allow control of Finder?",
        "mode": "form",
        "requestedSchema": { "type": "object", "properties": {
            "choice": { "type": "string", "oneOf": [
                { "const": "allow_always", "title": "Always" },
                { "const": "allow_once", "title": "Once" },
            ] },
        }, "required": ["choice"] },
    });
    let asked = tokio::spawn(callbacks.elicitation(json!({ "request": request, "requestId": 7 })));
    let events = until(&mut harness.events, "turn_item.updated", "waiting").await;
    let shown = card(&events);
    assert_eq!(shown["requestKind"], "mcp-elicitation");
    assert_eq!(shown["appName"], "computer-use");
    harness
        .session
        .respond(json!({ "requestId": request_id(&events), "decision": "acceptForSession" }))
        .unwrap();
    let accepted = json!({ "action": "accept", "content": { "choice": "allow_once" } });
    assert_eq!(asked.await.unwrap().unwrap(), accepted);
    // Asked again in the session, it is answered without a card.
    let again = callbacks
        .elicitation(json!({ "request": request, "requestId": 8 }))
        .await
        .unwrap();
    assert_eq!(again, accepted);

    // A link to open cannot be answered from a card.
    let link = callbacks
        .elicitation(json!({
            "request": { "serverName": "x", "message": "Sign in", "mode": "url", "url": "https://example.com" },
            "requestId": 9,
        }))
        .await
        .unwrap();
    assert_eq!(link, json!({ "action": "cancel" }));
}

#[tokio::test]
async fn a_query_that_ends_cancels_what_it_asked() {
    let mut harness = harness();
    asking_turn(&harness).await;
    let callbacks = harness.sdk.query(0).unwrap().callbacks().unwrap();
    let asked = tokio::spawn(callbacks.can_use_tool(json!({
        "toolName": "Write",
        "input": { "file_path": "/work/a.rs" },
        "options": { "toolUseID": "tool-1" },
    })));
    until(&mut harness.events, "runtime_request.updated", "pending").await;
    harness
        .sdk
        .query(0)
        .unwrap()
        .end(crate::pipe::QueryEnd::default())
        .unwrap();
    let answer = asked.await.unwrap().unwrap();
    assert_eq!(answer["behavior"], "deny");
    assert_eq!(answer["interrupt"], true);
    until(&mut harness.events, "turn_item.updated", "cancelled").await;
}

#[tokio::test]
async fn plan_mode_without_approvals_refuses_tools_and_shows_the_proposed_plan() {
    let mut harness = harness();
    let mut input = turn_input("a1", "go");
    input["runtimePolicy"]["interactionMode"] = json!("plan");
    input["runtimePolicy"]["approvalPolicy"] = json!("never");
    harness.session.start_turn(input).await.unwrap();
    prompt(&harness, 0).await;
    let callbacks = harness.sdk.query(0).unwrap().callbacks().unwrap();
    let answer = callbacks
        .can_use_tool(json!({
            "toolName": "Bash",
            "input": { "command": "ls" },
            "options": { "toolUseID": "tool-1" },
        }))
        .await
        .unwrap();
    assert_eq!(
        answer["message"],
        "This tool requires approval in Plan mode, but approvals are disabled for this thread."
    );

    let plan = callbacks
        .can_use_tool(json!({
            "toolName": "ExitPlanMode",
            "input": { "plan": "1. Build\n2. Test" },
            "options": { "toolUseID": "tool-2" },
        }))
        .await
        .unwrap();
    assert_eq!(plan["behavior"], "deny");
    let events = until(&mut harness.events, "turn_item.updated", "completed").await;
    let shown = events.last().unwrap();
    assert_eq!(shown["turnItem"]["type"], "proposed_plan");
    assert_eq!(shown["turnItem"]["markdown"], "1. Build\n2. Test");
    assert!(
        events.iter().any(
            |event| event["type"] == "plan.updated" && event["plan"]["kind"] == "proposed_plan"
        )
    );
}

#[tokio::test]
async fn a_subagent_start_hook_carries_the_device_instructions() {
    let harness = harness();
    let output = harness
        .session
        .hook(&json!({ "event": "SubagentStart", "matcher": 0, "input": {}, "toolUseId": null }));
    assert_eq!(
        output["hookSpecificOutput"]["hookEventName"],
        "SubagentStart"
    );
    assert_eq!(harness.session.hook(&json!({ "event": "Stop" })), json!({}));
}
