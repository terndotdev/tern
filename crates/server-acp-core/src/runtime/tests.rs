//! The runtime against a scripted agent.

mod adoption;

use std::sync::Arc;

use futures_util::future::BoxFuture;
use serde_json::{Map, Value, json};
use tokio::sync::mpsc;

use super::config::{ConfigValue, WriteOptions};
use super::prompt::PromptHooks;
use super::{AcpRuntime, CancelBehavior, ClientHandler, Options, RuntimeEvent};
use crate::model::AcpParsedSessionEvent as Parsed;
use crate::rpc::AcpError;
use crate::testing::FakeAgent;

struct Client;

impl ClientHandler for Client {
    fn request(
        &self,
        _request_id: String,
        method: String,
        _params: Value,
    ) -> BoxFuture<'static, Result<Value, AcpError>> {
        Box::pin(async move { Err(AcpError::method_not_found(&method)) })
    }
}

fn options() -> Options {
    Options {
        cwd: "/work".into(),
        client_capabilities: json!({ "fs": { "readTextFile": true } }),
        client_info: json!({ "name": "tern", "version": "0" }),
        ..Options::default()
    }
}

fn runtime(options: Options) -> (AcpRuntime, mpsc::UnboundedReceiver<RuntimeEvent>, FakeAgent) {
    let (agent, reader, writer) = FakeAgent::pipes();
    let (runtime, events) = AcpRuntime::connect(options, Arc::new(Client), None, reader, writer);
    (runtime, events, agent)
}

fn model_option(current: &str) -> Value {
    json!({
        "id": "model",
        "name": "Model",
        "category": "model",
        "type": "select",
        "currentValue": current,
        "options": [
            { "value": "a", "name": "A" },
            { "value": "b", "name": "B" },
            { "value": "c", "name": "C" },
        ],
    })
}

/// Starts a session `s1` on an agent that loads nothing.
async fn started() -> (AcpRuntime, mpsc::UnboundedReceiver<RuntimeEvent>, FakeAgent) {
    started_with(options(), vec![model_option("a")]).await
}

/// Starts a session `s1` with these options, on an agent that can load sessions.
async fn started_with(
    options: Options,
    config_options: Vec<Value>,
) -> (AcpRuntime, mpsc::UnboundedReceiver<RuntimeEvent>, FakeAgent) {
    let (runtime, events, mut agent) = runtime(options);
    let start = tokio::spawn({
        let runtime = runtime.clone();
        async move { runtime.start().await }
    });
    let initialize = agent.expect("initialize").await.unwrap();
    agent
        .answer(
            &initialize,
            json!({ "protocolVersion": 1, "agentCapabilities": { "loadSession": true } }),
        )
        .await
        .unwrap();
    let new = agent.expect("session/new").await.unwrap();
    agent
        .answer(
            &new,
            json!({ "sessionId": "s1", "configOptions": config_options }),
        )
        .await
        .unwrap();
    start.await.unwrap().unwrap();
    (runtime, events, agent)
}

#[tokio::test]
async fn what_the_agent_sends_while_the_session_opens_applies_after() {
    let (runtime, _, mut agent) = runtime(options());
    let start = tokio::spawn({
        let runtime = runtime.clone();
        async move { runtime.start().await }
    });
    let initialize = agent.expect("initialize").await.unwrap();
    assert_eq!(initialize["params"]["protocolVersion"], 2);
    agent
        .answer(
            &initialize,
            json!({ "protocolVersion": 1, "agentCapabilities": {} }),
        )
        .await
        .unwrap();
    let new = agent.expect("session/new").await.unwrap();
    assert_eq!(new["params"]["cwd"], "/work");
    agent
        .update(
            "s1",
            json!({ "sessionUpdate": "config_option_update", "configOptions": [model_option("b")] }),
        )
        .await.unwrap();
    agent
        .answer(
            &new,
            json!({ "sessionId": "s1", "configOptions": [model_option("a")] }),
        )
        .await
        .unwrap();
    let started = start.await.unwrap().unwrap();
    assert_eq!(started.session_id, "s1");
    assert_eq!(started.model_config_id.as_deref(), Some("model"));
    assert_eq!(runtime.config_options()[0]["currentValue"], "b");
}

#[tokio::test]
async fn an_auth_required_session_signs_in_with_the_agents_method_and_retries() {
    let (runtime, _, mut agent) = runtime(options());
    let start = tokio::spawn({
        let runtime = runtime.clone();
        async move { runtime.start().await }
    });
    let initialize = agent.expect("initialize").await.unwrap();
    agent
        .answer(
            &initialize,
            json!({ "protocolVersion": 1, "authMethods": [{ "id": "login", "name": "Login" }] }),
        )
        .await
        .unwrap();
    let new = agent.expect("session/new").await.unwrap();
    agent.fail(&new, -32000, "Please sign in").await.unwrap();
    let authenticate = agent.expect("authenticate").await.unwrap();
    assert_eq!(authenticate["params"], json!({ "methodId": "login" }));
    agent.answer(&authenticate, json!({})).await.unwrap();
    let new = agent.expect("session/new").await.unwrap();
    agent
        .answer(&new, json!({ "sessionId": "s1" }))
        .await
        .unwrap();
    assert_eq!(start.await.unwrap().unwrap().session_id, "s1");
}

#[tokio::test]
async fn the_assistants_text_is_one_segment_per_run_of_text() {
    let (runtime, mut events, mut agent) = started().await;
    let prompt = tokio::spawn({
        let runtime = runtime.clone();
        async move {
            let mut payload = Map::new();
            payload.insert("prompt".into(), json!([{ "type": "text", "text": "Hi" }]));
            runtime.prompt(payload, PromptHooks::default()).await
        }
    });
    let request = agent.expect("session/prompt").await.unwrap();
    assert_eq!(request["params"]["sessionId"], "s1");
    agent
        .update(
            "s1",
            json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "Hello" } }),
        )
        .await.unwrap();
    agent
        .answer(&request, json!({ "stopReason": "end_turn" }))
        .await
        .unwrap();
    assert_eq!(prompt.await.unwrap().unwrap()["stopReason"], "end_turn");

    let mut seen = Vec::new();
    while let Ok(event) = events.try_recv() {
        if let RuntimeEvent::Parsed(event) = event {
            seen.push(event);
        }
    }
    let [
        Parsed::AssistantItemStarted { item_id },
        Parsed::ContentDelta {
            item_id: Some(delta_item),
            text,
            ..
        },
        Parsed::AssistantItemCompleted { item_id: completed },
    ] = seen.as_slice()
    else {
        panic!("unexpected events: {seen:?}");
    };
    assert!(item_id.starts_with("assistant:s1:runtime:"));
    assert!(item_id.ends_with(":segment:0"));
    assert_eq!((delta_item, completed), (item_id, item_id));
    assert_eq!(text, "Hello");
}

#[tokio::test]
async fn complete_assistant_and_thought_updates_emit_replacements() {
    let (runtime, mut events, mut agent) = started().await;
    let prompt = tokio::spawn({
        let runtime = runtime.clone();
        async move { runtime.prompt(Map::new(), PromptHooks::default()).await }
    });
    let request = agent.expect("session/prompt").await.unwrap();
    agent
        .update(
            "s1",
            json!({
                "sessionUpdate": "agent_message_chunk", "messageId": "m",
                "content": { "type": "text", "text": "Draft" },
            }),
        )
        .await
        .unwrap();
    agent.update("s1", json!({
        "sessionUpdate": "agent_message", "messageId": "m",
        "content": [{ "type": "text", "text": "Final" }, { "type": "text", "text": "Answer" }],
    })).await.unwrap();
    agent
        .update(
            "s1",
            json!({
                "sessionUpdate": "agent_thought", "messageId": "t",
                "content": [{ "type": "text", "text": "Reason" }],
            }),
        )
        .await
        .unwrap();
    agent
        .answer(&request, json!({ "stopReason": "end_turn" }))
        .await
        .unwrap();
    prompt.await.unwrap().unwrap();

    let seen: Vec<_> = std::iter::from_fn(|| events.try_recv().ok()).collect();
    let [
        RuntimeEvent::Parsed(Parsed::AssistantItemStarted { item_id }),
        RuntimeEvent::Parsed(Parsed::ContentDelta {
            item_id: Some(delta),
            ..
        }),
        RuntimeEvent::Parsed(Parsed::ContentCompleted {
            item_id: Some(replacement),
            message_id: Some(message),
            text,
            ..
        }),
        RuntimeEvent::Parsed(Parsed::AssistantItemCompleted { item_id: end }),
        RuntimeEvent::Parsed(Parsed::ThoughtCompleted {
            message_id: Some(thought),
            text: reason,
            ..
        }),
    ] = seen.as_slice()
    else {
        panic!("unexpected events: {seen:?}");
    };
    assert_eq!((delta, replacement, end), (item_id, item_id, item_id));
    assert_eq!(message, "m");
    assert_eq!(text, "Final\nAnswer");
    assert_eq!(thought, "t");
    assert_eq!(reason, "Reason");
}

#[tokio::test]
async fn an_update_the_agent_pushes_during_a_write_wins_over_its_answer() {
    let (runtime, _, mut agent) = started().await;
    let write = tokio::spawn({
        let runtime = runtime.clone();
        async move {
            runtime
                .set_config_option(
                    "model",
                    ConfigValue::Text("b".into()),
                    WriteOptions::default(),
                )
                .await
        }
    });
    let request = agent.expect("session/set_config_option").await.unwrap();
    assert_eq!(request["params"]["value"], "b");
    agent
        .update(
            "s1",
            json!({ "sessionUpdate": "config_option_update", "configOptions": [model_option("c")] }),
        )
        .await.unwrap();
    agent
        .answer(&request, json!({ "configOptions": [model_option("b")] }))
        .await
        .unwrap();
    write.await.unwrap().unwrap();
    assert_eq!(runtime.config_options()[0]["currentValue"], "c");
}

#[tokio::test]
async fn a_value_the_option_does_not_offer_is_refused_before_it_is_sent() {
    let (runtime, _, _agent) = started().await;
    let error = runtime
        .set_config_option(
            "model",
            ConfigValue::Text("z".into()),
            WriteOptions::default(),
        )
        .await
        .unwrap_err();
    assert_eq!(error.request_code(), Some(-32602));
    assert_eq!(
        error.to_string(),
        "Invalid value \"z\" for session config option \"model\": expected one of a, b, c"
    );
}

#[tokio::test]
async fn a_cancel_ends_the_prompt_as_cancelled_and_tells_the_agent() {
    let (runtime, _, mut agent) = started().await;
    let prompt = tokio::spawn({
        let runtime = runtime.clone();
        async move { runtime.prompt(Map::new(), PromptHooks::default()).await }
    });
    agent.expect("session/prompt").await.unwrap();
    runtime.cancel().await.unwrap();
    let cancel = agent.expect("session/cancel").await.unwrap();
    assert_eq!(cancel["params"]["sessionId"], "s1");
    assert_eq!(
        prompt.await.unwrap().unwrap(),
        json!({ "stopReason": "cancelled" })
    );
}

#[tokio::test(start_paused = true)]
async fn a_load_that_never_answers_is_loaded_once_its_replay_goes_quiet() {
    let (runtime, _, mut agent) = runtime(Options {
        resume_session_id: Some("old".into()),
        session_load_replay_idle_readiness: true,
        ..options()
    });
    let start = tokio::spawn({
        let runtime = runtime.clone();
        async move { runtime.start().await }
    });
    let initialize = agent.expect("initialize").await.unwrap();
    agent
        .answer(
            &initialize,
            json!({ "protocolVersion": 1, "agentCapabilities": { "loadSession": true } }),
        )
        .await
        .unwrap();
    let load = agent.expect("session/load").await.unwrap();
    assert_eq!(load["params"]["sessionId"], "old");
    agent
        .update(
            "old",
            json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "earlier" } }),
        )
        .await.unwrap();
    let started = start.await.unwrap().unwrap();
    assert_eq!(started.session_id, "old");
    assert_eq!(
        started.session_setup_result["_meta"]["ternSessionLoadReady"],
        "replay_idle"
    );
}

fn mode(current: &str) -> Value {
    json!({
        "id": "mode",
        "name": "Mode",
        "category": "mode",
        "type": "select",
        "currentValue": current,
        "options": [{ "value": "a", "name": "A" }, { "value": "b", "name": "B" }, { "value": "c", "name": "C" }],
    })
}

#[tokio::test]
async fn a_mode_the_agent_pushes_during_a_mode_write_wins_over_its_answer() {
    let (runtime, _, mut agent) = started_with(options(), vec![mode("a")]).await;
    let write = tokio::spawn({
        let runtime = runtime.clone();
        async move { runtime.set_mode("b").await }
    });
    let request = agent.expect("session/set_config_option").await.unwrap();
    agent
        .update(
            "s1",
            json!({ "sessionUpdate": "config_option_update", "configOptions": [mode("c")] }),
        )
        .await
        .unwrap();
    agent
        .answer(&request, json!({ "configOptions": [mode("b")] }))
        .await
        .unwrap();
    write.await.unwrap().unwrap();
    assert_eq!(runtime.mode_state().unwrap().current_mode_id, "c");
}

#[tokio::test(start_paused = true)]
async fn a_late_answer_to_an_earlier_load_is_not_taken_for_a_later_ones() {
    let readiness = Options {
        session_load_replay_idle_readiness: true,
        ..options()
    };
    let (runtime, _, mut agent) = started_with(readiness, vec![model_option("a")]).await;
    let mut loads = Vec::new();
    for _ in 0..2 {
        let load = tokio::spawn({
            let runtime = runtime.clone();
            async move { runtime.load_session("old", None).await }
        });
        loads.push(agent.expect("session/load").await.unwrap());
        agent
            .update(
                "old",
                json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "earlier" } }),
            )
            .await.unwrap();
        load.await.unwrap().unwrap();
    }
    agent
        .answer(&loads[0], json!({ "configOptions": [model_option("c")] }))
        .await
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    assert_eq!(runtime.config_options()[0]["currentValue"], "a");
}

#[tokio::test]
async fn a_mode_written_as_an_option_is_the_sessions_mode() {
    let (runtime, _, mut agent) = started_with(options(), vec![mode("a")]).await;
    let write = tokio::spawn({
        let runtime = runtime.clone();
        async move {
            let value = ConfigValue::Text("b".into());
            runtime
                .set_config_option("mode", value, WriteOptions::default())
                .await
        }
    });
    let request = agent.expect("session/set_config_option").await.unwrap();
    agent
        .answer(&request, json!({ "configOptions": [mode("b")] }))
        .await
        .unwrap();
    write.await.unwrap().unwrap();
    assert_eq!(runtime.mode_state().unwrap().current_mode_id, "b");
}

#[tokio::test]
async fn a_prompt_whose_caller_stops_waiting_is_let_go() {
    for behavior in [CancelBehavior::default(), CancelBehavior::WaitForPrompt] {
        let (runtime, _, mut agent) = started_with(
            Options {
                cancel_behavior: behavior,
                ..options()
            },
            vec![model_option("a")],
        )
        .await;
        let prompt = tokio::spawn({
            let runtime = runtime.clone();
            async move { runtime.prompt(Map::new(), PromptHooks::default()).await }
        });
        agent.expect("session/prompt").await.unwrap();
        prompt.abort();
        let _ = prompt.await;
        assert!(runtime.inner().lock().active_prompt.is_none());
        // An agent that waits for its prompt cannot be told it is over, so it is stopped.
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        let stopped = runtime.started().is_err();
        assert_eq!(stopped, behavior == CancelBehavior::WaitForPrompt);
    }
}

#[tokio::test]
async fn a_load_its_caller_gives_up_on_does_not_hold_back_the_sessions_updates() {
    let readiness = Options {
        session_load_replay_idle_readiness: true,
        ..options()
    };
    let (runtime, _, mut agent) = started_with(readiness, vec![model_option("a")]).await;
    let load = tokio::spawn({
        let runtime = runtime.clone();
        async move { runtime.load_session("s1", None).await }
    });
    agent.expect("session/load").await.unwrap();
    load.abort();
    let _ = load.await;
    agent
        .update(
            "s1",
            json!({ "sessionUpdate": "config_option_update", "configOptions": [model_option("c")] }),
        )
        .await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    assert_eq!(runtime.config_options()[0]["currentValue"], "c");
}

#[tokio::test]
async fn a_prompt_whose_turn_stopped_before_it_went_out_is_not_sent() {
    let (runtime, _, mut agent) = started().await;
    let hooks = PromptHooks {
        stopped: Some(Box::new(|| true)),
        ..PromptHooks::default()
    };
    let answer = runtime.prompt(Map::new(), hooks).await.unwrap();
    assert_eq!(answer, json!({ "stopReason": "cancelled" }));
    let mut payload = Map::new();
    payload.insert("prompt".into(), json!("next"));
    let next = tokio::spawn({
        let runtime = runtime.clone();
        async move { runtime.prompt(payload, PromptHooks::default()).await }
    });
    // The first message the agent reads is the next prompt: the stopped one never went out.
    let request = agent.expect("session/prompt").await.unwrap();
    assert_eq!(request["params"]["prompt"], "next");
    agent
        .answer(&request, json!({ "stopReason": "end_turn" }))
        .await
        .unwrap();
    next.await.unwrap().unwrap();
}

#[tokio::test]
async fn the_registry_stopping_the_process_it_lent_ends_the_agent() {
    let (stop, stopped) = tokio::sync::watch::channel(false);
    // An agent that never answers.
    let (command, args): (&str, &[&str]) = if cfg!(windows) {
        ("powershell", &["-NoProfile", "-Command", "Start-Sleep 30"])
    } else {
        ("/bin/sleep", &["30"])
    };
    let mut options = options();
    options.spawn = crate::rpc::Spawn {
        command: command.to_owned(),
        args: args.iter().map(|&arg| arg.to_owned()).collect(),
        cwd: None,
        env: None,
    };
    options.hooks.stop = Some(stopped);
    let (runtime, _events) = AcpRuntime::spawn(options, Arc::new(Client)).unwrap();
    let initialize = tokio::spawn({
        let runtime = runtime.clone();
        async move { runtime.initialize().await }
    });
    stop.send(true).unwrap();
    let answer = tokio::time::timeout(std::time::Duration::from_secs(10), initialize)
        .await
        .expect("the stopped agent's call ends")
        .unwrap();
    assert!(answer.is_err());
}
