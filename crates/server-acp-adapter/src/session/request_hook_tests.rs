//! What a flavor changes in what the agent asks and how the session is set up: the mode the
//! policy picks and the modes a runtime mode bounds, the approval card's choices, a permission
//! request that is a question, its own elicitation forms, and the files the agent reads.

use std::sync::Arc;

use futures_util::future::BoxFuture;
use serde_json::{Map, Value, json};
use tern_server_acp_core::elicitation::{
    ElicitationQuestionForm, UserInputOption, UserInputQuestion,
};
use tern_server_acp_core::flavor::{Flavor, PermissionQuestion};
use tern_server_acp_core::rpc::AcpError;

use super::tests::{Harness, Opening, host, opened_with, policy, start};

/// A flavor whose modes are permission levels, as Antigravity's are. `policy_modes` sets the
/// policy's mode, for an agent that has modes.
#[derive(Default)]
struct Asking {
    policy_modes: bool,
}

impl Flavor for Asking {
    fn session_mode_for_policy(&self, policy: &Value) -> Option<String> {
        let mode = policy["runtimeMode"].as_str()?;
        self.policy_modes.then(|| format!("policy-{mode}"))
    }

    fn maps_session_modes(&self) -> bool {
        true
    }

    fn runtime_mode_for_session_mode(&self, mode_id: &str) -> Option<&'static str> {
        match mode_id {
            "ask" => Some("approval-required"),
            "yolo" => Some("full-access"),
            _ => None,
        }
    }

    fn approval_options(&self, _request: &Value) -> Option<Vec<Value>> {
        Some(vec![
            json!({ "decision": "accept", "label": "Allow once" }),
            json!({ "decision": "decline", "label": "Deny" }),
        ])
    }

    fn extract_permission_question(&self, request: &Value) -> Option<PermissionQuestion> {
        if request["toolCall"]["kind"] != "think" {
            return None;
        }
        Some(PermissionQuestion {
            question: question("pick", "Which one?"),
            respond: Box::new(|answers: &Map<String, Value>| {
                let pick = answers.get("pick")?.as_str()?.to_owned();
                Some(json!({ "outcome": { "outcome": "selected", "optionId": pick } }))
            }),
        })
    }

    fn extract_elicitation_form(&self, request: &Value) -> Option<ElicitationQuestionForm> {
        if request["_meta"]["native"] != true {
            return None;
        }
        Some(ElicitationQuestionForm {
            questions: vec![question("color", "Which color?")],
            respond: Box::new(|answers| json!({ "action": "accept", "content": answers })),
        })
    }

    fn reads_text_files(&self) -> bool {
        true
    }

    fn read_text_file(
        &self,
        request: Value,
        cwd: Option<String>,
    ) -> BoxFuture<'static, Result<Value, AcpError>> {
        Box::pin(async move {
            let path = request["path"].as_str().unwrap_or_default().to_owned();
            Ok(json!({ "content": format!("{path} in {}", cwd.unwrap_or_default()) }))
        })
    }
}

fn question(id: &str, text: &str) -> UserInputQuestion {
    UserInputQuestion {
        id: id.into(),
        header: "Pick".into(),
        question: text.into(),
        options: vec![UserInputOption {
            label: "red".into(),
            description: "Red".into(),
            value: None,
            preview: None,
        }],
        multi_select: None,
        allow_custom_answer: None,
        initial_answer: None,
        required: None,
    }
}

const MODES: fn() -> Value = || {
    json!({
        "currentModeId": "ask",
        "availableModes": [
            { "id": "ask", "name": "Ask" },
            { "id": "yolo", "name": "Yolo" },
            { "id": "policy-approval-required", "name": "Policy" },
        ],
    })
};

/// Opens a session whose user picked `mode` as `option`, answering the agent's `session/set_mode` writes;
/// the modes the session set, in order.
async fn open_picking(option: &str, mode: &str) -> Vec<String> {
    let input = json!({
        "providerSessionId": "ps1",
        "threadId": "t1",
        "modelSelection": {
            "instanceId": "local",
            "model": "default",
            "options": [{ "id": option, "value": mode }],
        },
        "runtimePolicy": policy("approval-required"),
    });
    let flavor = Asking { policy_modes: true };
    let mut opening = Opening::start(input, Arc::new(flavor), host());
    let request = opening.agent.expect("initialize").await.unwrap();
    opening
        .agent
        .answer(
            &request,
            json!({ "protocolVersion": 1, "agentCapabilities": {} }),
        )
        .await
        .unwrap();
    let request = opening.agent.expect("session/new").await.unwrap();
    opening
        .agent
        .answer(&request, json!({ "sessionId": "s1", "modes": MODES() }))
        .await
        .unwrap();
    let mut set = Vec::new();
    let mut opening = Some(opening);
    loop {
        let agent = &mut opening.as_mut().unwrap().agent;
        let next = tokio::time::timeout(std::time::Duration::from_secs(5), agent.next()).await;
        let Ok(request) = next else { break };
        let request = request.unwrap();
        assert_eq!(request["method"], "session/set_mode");
        set.push(request["params"]["modeId"].as_str().unwrap().to_owned());
        agent.answer(&request, json!({})).await.unwrap();
        if set.len() == 2 {
            break;
        }
    }
    opening.take().unwrap().opened().await;
    set
}

#[tokio::test(start_paused = true)]
async fn the_policys_mode_goes_first_and_a_picked_mode_stays_within_the_runtime_mode() {
    // Today's id, and the one a thread saved before #910 has.
    for option in ["_tern/session-mode", "_t3/session-mode"] {
        assert_eq!(
            open_picking(option, "ask").await,
            ["policy-approval-required", "ask"],
            "{option}"
        );
        // Yolo grants full access, above the thread's approval-required.
        assert_eq!(
            open_picking(option, "yolo").await,
            ["policy-approval-required"],
            "{option}"
        );
    }
}

async fn opened() -> Harness {
    opened_with(
        "approval-required",
        json!({ "protocolVersion": 1, "agentCapabilities": {} }),
        Arc::new(Asking::default()),
    )
    .await
}

async fn ask(harness: &mut Harness, id: u64, kind: &str) {
    harness
        .agent
        .send(json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "session/request_permission",
            "params": {
                "sessionId": "s1",
                "toolCall": { "toolCallId": "c1", "kind": kind, "title": "Edit a.rs" },
                "options": [
                    { "optionId": "once", "name": "Allow", "kind": "allow_once" },
                    { "optionId": "always", "name": "Always", "kind": "allow_always" },
                    { "optionId": "no", "name": "Reject", "kind": "reject_once" },
                ],
            },
        }))
        .await
        .unwrap();
}

async fn respond(harness: &mut Harness, answer: Value) -> Value {
    let answered = tokio::spawn({
        let session = harness.runtime.session.clone();
        async move { session.respond(answer).await }
    });
    let sent = harness.agent.next().await.unwrap();
    answered
        .await
        .unwrap()
        .expect("the answer reached the agent");
    sent
}

#[tokio::test]
async fn an_approval_offers_the_flavors_choices_and_this_session_is_not_one() {
    let mut harness = opened().await;
    start(&mut harness, "edit it", "approval-required").await;
    ask(&mut harness, 7, "edit").await;
    let request = harness.next("runtime_request.updated").await;
    let request_id = request["runtimeRequest"]["id"].clone();
    let card = harness.next("turn_item.updated").await;
    assert_eq!(card["turnItem"]["options"][0]["label"], "Allow once");
    let sent = respond(
        &mut harness,
        json!({ "requestId": request_id, "decision": "acceptForSession" }),
    )
    .await;
    assert_eq!(
        sent["result"],
        json!({ "outcome": { "outcome": "selected", "optionId": "once" } })
    );
}

#[tokio::test]
async fn a_permission_request_that_is_a_question_is_answered_as_the_flavor_says() {
    let mut harness = opened().await;
    start(&mut harness, "think", "approval-required").await;
    ask(&mut harness, 8, "think").await;
    let request = harness.next("runtime_request.updated").await;
    assert_eq!(request["runtimeRequest"]["kind"], "user_input");
    let request_id = request["runtimeRequest"]["id"].clone();
    let sent = respond(
        &mut harness,
        json!({ "requestId": request_id, "answers": { "pick": "always" } }),
    )
    .await;
    assert_eq!(sent["id"], 8);
    assert_eq!(
        sent["result"],
        json!({ "outcome": { "outcome": "selected", "optionId": "always" } })
    );
}

#[tokio::test]
async fn the_flavors_own_form_answers_an_elicitation() {
    let mut harness = opened().await;
    start(&mut harness, "ask me", "approval-required").await;
    harness
        .agent
        .send(json!({
            "jsonrpc": "2.0",
            "id": 9,
            "method": "elicitation/create",
            "params": {
                "sessionId": "s1",
                "mode": "form",
                "message": "Pick a color",
                "requestedSchema": { "type": "object", "properties": {} },
                "_meta": { "native": true },
            },
        }))
        .await
        .unwrap();
    let request = harness.next("runtime_request.updated").await;
    let request_id = request["runtimeRequest"]["id"].clone();
    let card = harness.next("turn_item.updated").await;
    assert_eq!(card["turnItem"]["questions"][0]["id"], "color");
    let sent = respond(
        &mut harness,
        json!({ "requestId": request_id, "answers": { "color": "red" } }),
    )
    .await;
    assert_eq!(
        sent["result"],
        json!({ "action": "accept", "content": { "color": "red" } })
    );
}

#[tokio::test]
async fn the_agent_reads_a_file_through_the_flavor_in_the_sessions_folder() {
    let mut harness = opened().await;
    harness
        .agent
        .send(json!({
            "jsonrpc": "2.0",
            "id": 10,
            "method": "fs/read_text_file",
            "params": { "sessionId": "s1", "path": "/work/a.rs" },
        }))
        .await
        .unwrap();
    let answer = harness.agent.next().await.unwrap();
    assert_eq!(answer["result"]["content"], "/work/a.rs in /work");
}
