//! A new agent for the session: rollback goes on in a new session, a replacement that fails
//! keeps the running agent, a new native thread keeps the thread's id, and fork asks the agent.

use std::sync::Arc;

use serde_json::{Value, json};
use tern_server_acp_core::runtime::ClientHandler;
use tern_server_acp_core::testing::FakeAgent;

use super::Session;
use super::handler::Handler;
use super::open_tests::{input, session};

/// Opens `session` on `agent`, whose session is `s1`.
async fn open(session: &Arc<Session>, agent: &mut FakeAgent, capabilities: Value) {
    let opening = tokio::spawn({
        let session = session.clone();
        async move { session.open().await }
    });
    let request = agent.expect("initialize").await.unwrap();
    agent
        .answer(
            &request,
            json!({ "protocolVersion": 1, "agentCapabilities": capabilities }),
        )
        .await
        .unwrap();
    let request = agent.expect("session/new").await.unwrap();
    agent
        .answer(&request, json!({ "sessionId": "s1" }))
        .await
        .unwrap();
    opening.await.unwrap().expect("the session opens");
}

/// Starts `agent` as the replacement, whose session is `session_id`.
async fn start(agent: &mut FakeAgent, session_id: &str) {
    let request = agent.expect("initialize").await.unwrap();
    agent
        .answer(
            &request,
            json!({ "protocolVersion": 1, "agentCapabilities": {} }),
        )
        .await
        .unwrap();
    let request = agent.expect("session/new").await.unwrap();
    agent
        .update(
            session_id,
            json!({
                "sessionUpdate": "available_commands_update",
                "availableCommands": [{ "name": "review", "description": "" }],
            }),
        )
        .await
        .unwrap();
    agent
        .answer(&request, json!({ "sessionId": session_id }))
        .await
        .unwrap();
}

fn provider_thread() -> Value {
    json!({
        "id": "pt1",
        "appThreadId": "t1",
        "nativeThreadRef": { "driver": "acpRegistry", "nativeId": "s1", "strength": "strong" },
        "nativeConversationHeadRef": { "nativeId": "h1" },
        "nativeMetadata": { "other": true },
        "status": "running",
    })
}

fn commands(session: &Session, session_id: &str) -> bool {
    session
        .lock()
        .advertised_commands
        .borrow()
        .contains_key(session_id)
}

#[tokio::test]
async fn a_rollback_goes_on_in_a_new_session_of_a_new_agent() {
    let (session, mut agents) = session(input(None), 2);
    let mut next = agents.pop().unwrap();
    open(&session, &mut agents[0], json!({})).await;
    let rolling_back = tokio::spawn({
        let session = session.clone();
        async move {
            session
                .rollback_thread(json!({ "providerThread": provider_thread() }))
                .await
        }
    });
    start(&mut next, "s2").await;
    let result = rolling_back.await.unwrap().expect("the rollback succeeds");
    let thread = &result["providerThread"];
    assert_eq!(thread["id"], "pt1");
    assert_eq!(thread["nativeThreadRef"]["nativeId"], "s2");
    assert_eq!(thread["nativeConversationHeadRef"], Value::Null);
    assert_eq!(
        thread["nativeMetadata"],
        json!({ "other": true, "itemIdentityVersion": 2 })
    );
    assert_eq!(thread["status"], "idle");
    assert_eq!(result["messages"], json!([]));
    assert_eq!(session.lock().active_session_id.as_deref(), Some("s2"));
    // What the new agent said while it started reaches the session once it is committed.
    assert!(commands(&session, "s2"));
    // The replaced agent's callbacks no longer reach the session.
    let replaced = Handler {
        session: Arc::downgrade(&session),
        generation: 0,
        updates: None,
        update_permit: Default::default(),
    };
    replaced
        .session_update(json!({
            "sessionId": "s1",
            "update": { "sessionUpdate": "available_commands_update", "availableCommands": [] },
        }))
        .await;
    assert!(!commands(&session, "s1"));
}

#[tokio::test]
async fn a_rollback_whose_agent_fails_twice_keeps_the_running_agent() {
    let (session, mut agents) = session(input(None), 3);
    let mut second = agents.pop().unwrap();
    let mut first = agents.pop().unwrap();
    open(&session, &mut agents[0], json!({})).await;
    let generation = session.lock().generation;
    let rolling_back = tokio::spawn({
        let session = session.clone();
        async move {
            session
                .rollback_thread(json!({ "providerThread": provider_thread() }))
                .await
        }
    });
    for agent in [&mut first, &mut second] {
        let request = agent.expect("initialize").await.unwrap();
        agent.fail(&request, -32603, "no").await.unwrap();
    }
    assert!(rolling_back.await.unwrap().is_err());
    let state = session.lock();
    assert_eq!(state.active_session_id.as_deref(), Some("s1"));
    assert_eq!(state.generation, generation);
    assert!(state.candidate.is_none());
    assert!(state.runtime.is_some());
}

#[tokio::test]
async fn a_replacement_still_starting_when_the_session_closes_never_commits() {
    let (session, mut agents) = session(input(None), 2);
    let mut next = agents.pop().unwrap();
    open(&session, &mut agents[0], json!({})).await;
    let rolling_back = tokio::spawn({
        let session = session.clone();
        async move {
            session
                .rollback_thread(json!({ "providerThread": provider_thread() }))
                .await
        }
    });
    let request = next.expect("initialize").await.unwrap();
    next.answer(
        &request,
        json!({ "protocolVersion": 1, "agentCapabilities": {} }),
    )
    .await
    .unwrap();
    let request = next.expect("session/new").await.unwrap();
    session.close().await;
    next.answer(&request, json!({ "sessionId": "s2" }))
        .await
        .unwrap();
    assert!(rolling_back.await.unwrap().is_err());
    let state = session.lock();
    assert!(state.runtime.is_none());
    assert_ne!(state.active_session_id.as_deref(), Some("s2"));
}

#[tokio::test]
async fn a_new_native_thread_keeps_the_threads_id() {
    let (session, mut agents) = session(input(None), 2);
    let mut next = agents.pop().unwrap();
    open(&session, &mut agents[0], json!({})).await;
    let ensuring = tokio::spawn({
        let session = session.clone();
        async move {
            session
                .ensure_thread(json!({
                    "threadId": "t1",
                    "forceNewNativeThread": true,
                    "existingProviderThread": { "id": "pt-existing" },
                }))
                .await
        }
    });
    start(&mut next, "s2").await;
    let thread = ensuring.await.unwrap().expect("the thread is ensured");
    assert_eq!(thread["id"], "pt-existing");
    assert_eq!(thread["nativeThreadRef"]["nativeId"], "s2");
    assert_eq!(thread["nativeMetadata"]["itemIdentityVersion"], 2);
}

fn fork(provider_turn_id: Option<&str>) -> Value {
    json!({
        "sourceProviderThread": provider_thread(),
        "targetThreadId": "t2",
        "ownerNodeId": "node-1",
        "providerTurnId": provider_turn_id,
        "sourceProviderTurns": [
            { "id": "turn-1", "providerThreadId": "pt1", "ordinal": 1 },
            { "id": "turn-2", "providerThreadId": "pt1", "ordinal": 2 },
        ],
    })
}

#[tokio::test]
async fn a_fork_is_the_agents_fork_of_the_session() {
    let (session, mut agents) = session(input(None), 1);
    let agent = &mut agents[0];
    open(
        &session,
        agent,
        json!({ "sessionCapabilities": { "fork": {} } }),
    )
    .await;
    let forking = tokio::spawn({
        let session = session.clone();
        async move { session.fork_thread(fork(Some("turn-2"))).await }
    });
    let request = agent.expect("session/fork").await.unwrap();
    assert_eq!(request["params"]["sessionId"], "s1");
    agent
        .answer(&request, json!({ "sessionId": "s3" }))
        .await
        .unwrap();
    let thread = forking.await.unwrap().expect("the fork succeeds");
    assert_eq!(thread["appThreadId"], "t2");
    assert_eq!(thread["ownerNodeId"], "node-1");
    assert_eq!(thread["nativeThreadRef"]["nativeId"], "s3");
    assert_eq!(
        thread["forkedFrom"],
        json!({ "providerThreadId": "pt1", "providerTurnId": "turn-2" })
    );
    assert_eq!(session.lock().active_session_id.as_deref(), Some("s3"));
    // An earlier turn is not the session head, which the generic flavor cannot fork from.
    assert!(session.fork_thread(fork(Some("turn-1"))).await.is_err());
}

#[tokio::test]
async fn a_fork_needs_the_agents_session_fork() {
    let (session, mut agents) = session(input(None), 1);
    open(&session, &mut agents[0], json!({})).await;
    assert!(session.fork_thread(fork(None)).await.is_err());
}

#[tokio::test]
async fn complete_messages_replace_chunks_in_a_loaded_snapshot() {
    let (session, mut agents) = session(input(None), 1);
    let agent = &mut agents[0];
    open(&session, agent, json!({ "loadSession": true })).await;
    let reading = tokio::spawn({
        let session = session.clone();
        let mut thread = provider_thread();
        thread["nativeThreadRef"]["nativeId"] = json!("s2");
        async move {
            session
                .read_thread_snapshot(json!({ "providerThread": thread }))
                .await
        }
    });
    let load = agent.expect("session/load").await.unwrap();
    for (kind, text) in [
        ("agent_message", "Final reply"),
        ("agent_thought", "Final thought"),
    ] {
        for update in [
            json!({
                "sessionUpdate": format!("{kind}_chunk"), "messageId": kind,
                "content": { "type": "text", "text": "Draft" }
            }),
            json!({
                "sessionUpdate": kind, "messageId": kind,
                "content": [{ "type": "text", "text": text }]
            }),
        ] {
            agent
                .send(json!({
                    "jsonrpc": "2.0", "method": "session/update",
                    "params": { "sessionId": "s2", "_meta": { "isReplay": true }, "update": update }
                }))
                .await
                .unwrap();
        }
    }
    agent.answer(&load, json!({})).await.unwrap();
    let snapshot = reading.await.unwrap().unwrap();
    let messages = snapshot["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0]["text"], "Final reply");
    assert_eq!(messages[1]["text"], "Final thought");
    assert_eq!(snapshot["reasoningMessageIds"], json!([messages[1]["id"]]));
}
