//! Opening a session on the FakeAgent: what the session reports once open, and a session the
//! agent cannot load starting over.

use std::collections::HashMap;
use std::sync::Arc;

use serde_json::{Value, json};
use tern_server_provider::mcp_sessions::NoMcpSessions;
use tokio::sync::mpsc;

use super::handler::Handler;
use super::{Session, open};
use crate::adapter::instance::LocalInstance;
use crate::adapter::{AcpHost, SelfInvocation};
use crate::rpc::AcpError;
use crate::runtime::ClientHandler;
use crate::testing::FakeAgent;

/// A session whose runtimes run on FakeAgents, one per runtime it starts.
pub(super) fn session(input: Value, runtimes: usize) -> (Arc<Session>, Vec<FakeAgent>) {
    let host = Arc::new(AcpHost {
        instance: Arc::new(|_| None),
        environment: Arc::new(HashMap::new),
        invocation: SelfInvocation::default(),
        mcp: Arc::new(NoMcpSessions),
        resolve_attachment_path: Arc::new(|_| None),
        attachments_dir: "/attachments".into(),
        server_version: "0.0.0".into(),
        antigravity: Arc::new(crate::antigravity::host::NoAntigravityHost),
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
        Arc::new(crate::adapter::flavor::Generic),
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
    let request = agent.expect("initialize").await;
    assert_eq!(
        request["params"]["clientInfo"],
        json!({ "name": "tern", "title": "tern", "version": "0.0.0" })
    );
    agent
        .answer(
            &request,
            json!({ "protocolVersion": 1, "agentCapabilities": {} }),
        )
        .await;
    let request = agent.expect("session/new").await;
    assert_eq!(request["params"]["cwd"], "/work");
    agent.answer(&request, json!({ "sessionId": "s1" })).await;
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
    let request = agent.expect("initialize").await;
    agent
        .answer(
            &request,
            json!({ "protocolVersion": 1, "agentCapabilities": { "loadSession": true } }),
        )
        .await;
    let request = agent.expect("session/load").await;
    assert_eq!(request["params"]["sessionId"], "gone");
    agent.fail(&request, -32002, "Session not found").await;
    let agent = &mut retry;
    let request = agent.expect("initialize").await;
    agent
        .answer(
            &request,
            json!({ "protocolVersion": 1, "agentCapabilities": { "loadSession": true } }),
        )
        .await;
    let request = agent.expect("session/new").await;
    agent.answer(&request, json!({ "sessionId": "s2" })).await;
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
