//! Antigravity's text generation against a scripted agent: what it refuses and what it keeps.

use std::sync::Arc;

use serde_json::{Value, json};
use tern_server_acp_core::runtime::{AcpRuntime, Options};
use tern_server_acp_core::testing::{FakeAgent, runtime};
use tern_server_text_generation::Operation;

use super::*;

const SESSION: &str = "0b7c6b1e-3f4a-4d2b-9c1e-5a6b7c8d9e0f";

fn selection() -> Value {
    json!({ "instanceId": "antigravity", "model": "gemini-pro" })
}

/// A started session on a scripted agent, with `state` answering what the agent asks.
async fn started(state: &Arc<TextState>, session_id: &str) -> (AcpRuntime, FakeAgent) {
    let (runtime, mut events, mut agent) = runtime(Options::default(), state.clone());
    tokio::spawn(async move { while events.recv().await.is_some() {} });
    let start = tokio::spawn({
        let runtime = runtime.clone();
        async move { runtime.start().await }
    });
    let initialize = agent.expect("initialize").await.unwrap();
    agent
        .answer(
            &initialize,
            json!({ "protocolVersion": 1, "agentCapabilities": {} }),
        )
        .await
        .unwrap();
    let new = agent.expect("session/new").await.unwrap();
    agent
        .answer(
            &new,
            json!({
                "sessionId": session_id,
                "modes": {
                    "currentModeId": "default",
                    "availableModes": [{ "id": "default", "name": "Default" }],
                },
                "configOptions": [{
                    "id": "model",
                    "name": "Model",
                    "category": "model",
                    "type": "select",
                    "currentValue": "gemini-pro",
                    "options": [{ "value": "gemini-pro", "name": "Pro" }],
                }],
            }),
        )
        .await
        .unwrap();
    start.await.unwrap().unwrap();
    (runtime, agent)
}

/// Runs a generation while `script` plays the agent's side of the prompt.
async fn generation<F, Fut>(session_id: &str, script: F) -> Result<String, TextGenerationError>
where
    F: FnOnce(FakeAgent, Value) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = FakeAgent> + Send,
{
    let state = Arc::new(TextState::new(Operation::ThreadTitle));
    let (runtime, mut agent) = started(&state, session_id).await;
    let running = tokio::spawn({
        let (runtime, state) = (runtime.clone(), state.clone());
        let session = session_id.to_owned();
        async move {
            generate(
                &runtime,
                &state,
                &session,
                &selection(),
                None,
                "Write a title.",
            )
            .await
        }
    });
    if is_native_session_id(session_id) {
        let prompt = agent.expect("session/prompt").await.unwrap();
        let _agent = script(agent, prompt).await;
    }
    running.await.unwrap().map_err(|fail| match fail {
        Fail::Text(error) => error,
        Fail::Acp(error) => Operation::ThreadTitle.error(error.to_string()),
    })
}

/// The answer to request `id` and the prompt's cancel, which may come in either order.
async fn answer_and_cancel(agent: &mut FakeAgent, id: u64) -> Value {
    let (first, second) = (agent.next().await.unwrap(), agent.next().await.unwrap());
    let (answer, cancel) = if first["id"] == id {
        (first, second)
    } else {
        (second, first)
    };
    assert_eq!(answer["id"], id);
    assert_eq!(cancel["method"], "session/cancel");
    answer
}

fn chunk(text: &str) -> Value {
    json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": text } })
}

#[tokio::test]
async fn only_the_sessions_own_text_is_kept_and_the_prompt_asks_for_json_alone() {
    let answer = generation(SESSION, |mut agent, prompt| async move {
        let text = prompt["params"]["prompt"][0]["text"]
            .as_str()
            .unwrap()
            .to_owned();
        assert!(text.starts_with("Use only the input below. Do not use tools"));
        assert!(text.ends_with("Return only the requested JSON object.\n\nWrite a title."));
        agent
            .update("another-session", chunk("ignored"))
            .await
            .unwrap();
        agent.update(SESSION, chunk("  {\"title\":")).await.unwrap();
        agent
            .update(SESSION, chunk("\"Fix login\"}  "))
            .await
            .unwrap();
        agent
            .answer(&prompt, json!({ "stopReason": "end_turn" }))
            .await
            .unwrap();
        agent
    })
    .await;
    assert_eq!(answer.unwrap(), "{\"title\":\"Fix login\"}");
}

#[tokio::test]
async fn a_file_request_is_refused_and_fails_the_generation() {
    let answer = generation(SESSION, |mut agent, prompt| async move {
        agent
            .send(json!({
                "jsonrpc": "2.0",
                "id": 900,
                "method": "fs/read_text_file",
                "params": { "sessionId": SESSION, "path": "/etc/hosts" },
            }))
            .await
            .unwrap();
        // The generation cancels the prompt it no longer wants.
        let refusal = answer_and_cancel(&mut agent, 900).await;
        assert_eq!(refusal["error"]["code"], -32601);
        assert_eq!(refusal["error"]["message"], TOOLS_DISABLED);
        agent
            .answer(&prompt, json!({ "stopReason": "cancelled" }))
            .await
            .unwrap();
        agent
    })
    .await;
    assert_eq!(answer.unwrap_err().detail, TOOL_REQUESTED);
}

#[tokio::test]
async fn a_permission_request_is_answered_cancelled_and_fails_the_generation() {
    let answer = generation(SESSION, |mut agent, prompt| async move {
        agent
            .send(json!({
                "jsonrpc": "2.0",
                "id": 901,
                "method": "session/request_permission",
                "params": { "sessionId": SESSION, "toolCall": { "toolCallId": "t" }, "options": [] },
            }))
            .await.unwrap();
        let answer = answer_and_cancel(&mut agent, 901).await;
        assert_eq!(answer["result"]["outcome"]["outcome"], "cancelled");
        agent.answer(&prompt, json!({ "stopReason": "cancelled" })).await.unwrap();
        agent
    })
    .await;
    assert_eq!(answer.unwrap_err().detail, PERMISSION_REQUESTED);
}

#[tokio::test]
async fn reported_tool_work_fails_the_generation() {
    let answer = generation(SESSION, |mut agent, prompt| async move {
        agent
            .update(
                SESSION,
                json!({ "sessionUpdate": "tool_call", "toolCallId": "t", "title": "Read", "status": "pending" }),
            )
            .await.unwrap();
        agent.expect("session/cancel").await.unwrap();
        agent.answer(&prompt, json!({ "stopReason": "cancelled" })).await.unwrap();
        agent
    })
    .await;
    assert_eq!(answer.unwrap_err().detail, TOOL_WORK);
}

#[tokio::test]
async fn text_past_the_limit_fails_the_generation() {
    let answer = generation(SESSION, |mut agent, prompt| async move {
        agent
            .update(SESSION, chunk(&"x".repeat(MAX_OUTPUT_UNITS)))
            .await
            .unwrap();
        agent.update(SESSION, chunk("y")).await.unwrap();
        agent.expect("session/cancel").await.unwrap();
        agent
            .answer(&prompt, json!({ "stopReason": "cancelled" }))
            .await
            .unwrap();
        agent
    })
    .await;
    assert_eq!(answer.unwrap_err().detail, OUTPUT_LIMIT);
}

#[tokio::test]
async fn a_session_id_that_is_not_agy_s_fails_before_the_prompt() {
    let answer = generation("s1", |agent, _| async move { agent }).await;
    assert_eq!(
        answer.unwrap_err().detail,
        "Antigravity returned an invalid text helper session ID."
    );
}

#[test]
fn only_empty_skill_folders_may_be_left() {
    let folder = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(folder.path().join(".gemini/skills")).unwrap();
    std::fs::create_dir_all(folder.path().join(".agents")).unwrap();
    assert!(only_runtime_directories(folder.path()));
    std::fs::write(folder.path().join(".gemini/skills/note.md"), "x").unwrap();
    assert!(!only_runtime_directories(folder.path()));
}
