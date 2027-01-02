//! Opening a session on the FakeAgent: what the session reports once open, and a session the
//! agent cannot load starting over.

use std::collections::HashMap;
use std::sync::Arc;

use serde_json::{Value, json};
use tern_server_acp_core::flavor::LocalInstance;
use tern_server_acp_core::rpc::AcpError;
use tern_server_acp_core::runtime::ClientHandler;
use tern_server_acp_core::testing::FakeAgent;
use tern_server_provider::mcp_sessions::NoMcpSessions;
use tokio::sync::mpsc;

use super::handler::Handler;
use super::tests::SILENCE_NOTICE;
use super::{Session, open};
use crate::{AcpHost, SelfInvocation};

/// A session whose runtimes run on FakeAgents, one per runtime it starts.
pub(super) fn session(input: Value, runtimes: usize) -> (Arc<Session>, Vec<FakeAgent>) {
    let host = Arc::new(AcpHost {
        instance: Arc::new(|_| None),
        models: Arc::new(|_| Vec::new()),
        environment: Arc::new(HashMap::new),
        invocation: SelfInvocation::default(),
        mcp: Arc::new(NoMcpSessions),
        resolve_attachment_path: Arc::new(|_| None),
        silence_notice: Arc::new(|| SILENCE_NOTICE),
        drivers: Vec::new(),
    });
    let (sink, _events) = mpsc::channel(1024);
    let state = open::initial_state(&input);
    let instance = LocalInstance {
        command: "/agent".into(),
        args: Vec::new(),
        env: HashMap::new(),
        auth_method_id: None,
        custom_models: Vec::new(),
    };
    let session = Session::new(
        "local",
        input,
        instance,
        host,
        sink,
        state,
        Arc::new(tern_server_acp_core::flavor::Generic),
    );
    let mut agents = Vec::new();
    for _ in 0..runtimes {
        let (agent, reader, writer) = FakeAgent::pipes();
        session.lock().test_pipes.push((reader, writer));
        agents.push(agent);
    }
    (session, agents)
}

pub(super) fn input(initial_native_thread_id: Option<&str>) -> Value {
    let mut input = json!({
        "providerSessionId": "ps1",
        "threadId": "t1",
        "modelSelection": { "instanceId": "local", "model": "default" },
        "runtimePolicy": { "cwd": "/work", "runtimeMode": "full-access", "interactionMode": "default" },
    });
    if let Some(id) = initial_native_thread_id {
        input["initialNativeThreadId"] = json!(id);
    }
    input
}

#[tokio::test]
async fn an_open_session_reports_itself_ready_on_the_agents_session() {
    let (session, mut agents) = session(input(None), 1);
    let agent = &mut agents[0];
    let opening = tokio::spawn({
        let session = session.clone();
        async move { session.open().await }
    });
    let request = agent.expect("initialize").await.unwrap();
    assert_eq!(
        request["params"]["clientInfo"],
        json!({ "name": "tern", "title": "tern", "version": "0.0.0" })
    );
    agent
        .answer(
            &request,
            json!({ "protocolVersion": 1, "agentCapabilities": {} }),
        )
        .await
        .unwrap();
    let request = agent.expect("session/new").await.unwrap();
    assert_eq!(request["params"]["cwd"], "/work");
    agent
        .answer(&request, json!({ "sessionId": "s1" }))
        .await
        .unwrap();
    assert!(opening.await.unwrap().is_ok());
    let state = session.lock();
    assert_eq!(state.active_session_id.as_deref(), Some("s1"));
    assert_eq!(state.provider_session["status"], "ready");
    assert_eq!(state.provider_session["driver"], "acpRegistry");
    assert_eq!(state.provider_session["model"], "default");
}

#[tokio::test]
async fn a_session_the_agent_cannot_load_starts_over() {
    let (session, mut agents) = session(input(Some("gone")), 2);
    let mut retry = agents.pop().unwrap();
    let agent = &mut agents[0];
    let opening = tokio::spawn({
        let session = session.clone();
        async move { session.open().await }
    });
    let request = agent.expect("initialize").await.unwrap();
    agent
        .answer(
            &request,
            json!({ "protocolVersion": 1, "agentCapabilities": { "loadSession": true } }),
        )
        .await
        .unwrap();
    let request = agent.expect("session/load").await.unwrap();
    assert_eq!(request["params"]["sessionId"], "gone");
    agent
        .fail(&request, -32002, "Session not found")
        .await
        .unwrap();
    let agent = &mut retry;
    let request = agent.expect("initialize").await.unwrap();
    agent
        .answer(
            &request,
            json!({ "protocolVersion": 1, "agentCapabilities": { "loadSession": true } }),
        )
        .await
        .unwrap();
    let request = agent.expect("session/new").await.unwrap();
    agent
        .answer(&request, json!({ "sessionId": "s2" }))
        .await
        .unwrap();
    assert!(opening.await.unwrap().is_ok());
    {
        let state = session.lock();
        assert_eq!(state.active_session_id.as_deref(), Some("s2"));
        assert_eq!(
            state
                .initial_activation_failure
                .as_ref()
                .map(|(id, _)| id.as_str()),
            Some("gone")
        );
    }
    // The first runtime's callbacks no longer reach the session: its agent ending now does not
    // mark the new one gone.
    let first = Handler {
        session: Arc::downgrade(&session),
        generation: 0,
        updates: None,
        update_permit: Default::default(),
    };
    first.terminated(AcpError::transport("gone")).await;
    assert!(!session.lock().runtime_restart_required);
}

/// A session's close does not wait for an agent on its way, which nothing else would stop.
#[tokio::test]
async fn a_session_that_closed_while_its_agent_started_keeps_no_agent() {
    let (session, _agents) = session(input(None), 1);
    session.close().await;
    assert!(session.spawn_runtime(None).await.is_err());
    assert!(session.lock().runtime.is_none());
}
