//! The bridge-backed adapter: upstream's adapters in the Node bridge, reached through its
//! protocol (`docs/server-orchestration.md`, "Provider bridge"). It serves every driver the
//! registry routes to it.

use std::collections::HashSet;
use std::sync::Arc;

use serde_json::{Value, json};
use tern_server_bridge::{Bridge, Event};
use tokio::sync::mpsc;

use crate::adapter::{Answer, Opened, Operation, ProviderAdapter, SessionRuntime};
use crate::event::{EventSink, SessionEvent};

/// The bridge adapter's [`ProviderAdapter::name`].
pub const NAME: &str = "bridge";

pub struct BridgeAdapter {
    bridge: Arc<Bridge>,
}

impl BridgeAdapter {
    /// The adapter on `bridge`, which reports what the bridge's sessions send on `events` to
    /// `sink`, in the order they arrive.
    pub fn new(
        bridge: Arc<Bridge>,
        mut events: mpsc::Receiver<Event>,
        sink: EventSink,
    ) -> Arc<Self> {
        tokio::spawn(async move {
            while let Some(event) = events.recv().await {
                let Some(event) = session_event(event) else {
                    continue;
                };
                if sink.send(event).await.is_err() {
                    return;
                }
            }
        });
        Arc::new(Self { bridge })
    }

    fn ask(&self, method: &'static str, params: Value) -> Answer {
        let bridge = self.bridge.clone();
        Box::pin(async move { Ok(bridge.request(method, params).await?) })
    }
}

/// What the bridge sent, as the server takes it.
fn session_event(event: Event) -> Option<SessionEvent> {
    let (method, mut params) = match event {
        Event::Notification { method, params, .. } => (method, params),
        Event::Exited { .. } => return Some(SessionEvent::Exited { adapter: NAME }),
    };
    if method == "continuation.offer" {
        return Some(SessionEvent::ContinuationOffer(params));
    }
    let session_id = params["sessionId"].as_str()?.to_owned();
    match method.as_str() {
        "session.event" => Some(SessionEvent::Event {
            session_id,
            event: params["event"].take(),
        }),
        "session.ended" => Some(SessionEvent::Ended {
            session_id,
            error: params.get("error").cloned(),
        }),
        _ => None,
    }
}

impl ProviderAdapter for BridgeAdapter {
    fn name(&self) -> &'static str {
        NAME
    }

    fn capabilities(&self, instance_id: &str) -> Answer {
        self.ask(
            "provider.capabilities",
            json!({ "instanceId": instance_id }),
        )
    }

    fn plan_selection_transition(&self, instance_id: &str, input: Value) -> Answer {
        self.ask(
            "provider.planSelectionTransition",
            json!({ "instanceId": instance_id, "input": input }),
        )
    }

    fn try_handle_prompt_command(&self, input: Value) -> Answer {
        self.ask("provider.tryHandlePromptCommand", json!({ "input": input }))
    }

    fn open_session(&self, instance_id: &str, mut input: Value) -> Answer<Arc<dyn SessionRuntime>> {
        let bridge = self.bridge.clone();
        let id = input["providerSessionId"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let mcp_config = input
            .as_object_mut()
            .and_then(|fields| fields.shift_remove("mcpSession"));
        let mut params = json!({ "instanceId": instance_id, "input": input });
        if let Some(config) = mcp_config {
            params["mcpSession"] = config;
        }
        Box::pin(async move {
            let opened = bridge.request("session.open", params).await?;
            let session: Arc<dyn SessionRuntime> = Arc::new(BridgeSession {
                operations: opened["operations"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|name| Operation::from_method(name.as_str()?))
                    .collect(),
                opened: Opened {
                    provider_session: opened["providerSession"]
                        .as_object()
                        .cloned()
                        .unwrap_or_default(),
                    can_resume_after_restart: opened["canResumeAfterRestart"] != false,
                    background_tasks_end_with_process: opened["backgroundTasksEndWithProcess"]
                        == true,
                },
                bridge,
                id,
            });
            Ok(session)
        })
    }
}

/// A session the bridge holds.
struct BridgeSession {
    bridge: Arc<Bridge>,
    id: String,
    opened: Opened,
    /// What its runtime has (`session.open`'s `operations`).
    operations: HashSet<Operation>,
}

impl SessionRuntime for BridgeSession {
    fn adapter(&self) -> &'static str {
        NAME
    }

    fn id(&self) -> &str {
        &self.id
    }

    fn opened(&self) -> &Opened {
        &self.opened
    }

    fn supports(&self, operation: Operation) -> bool {
        self.operations.contains(&operation)
    }

    fn run(&self, operation: Operation, input: Value) -> Answer {
        // The sign-in's fields sit beside the session's id; every other operation's are its
        // `input`.
        let params = match (operation, input) {
            (Operation::McpSignIn, Value::Object(mut fields)) => {
                fields.insert("sessionId".into(), json!(self.id));
                Value::Object(fields)
            }
            (_, input) => json!({ "sessionId": self.id, "input": input }),
        };
        let bridge = self.bridge.clone();
        Box::pin(async move { Ok(bridge.request(operation.method(), params).await?) })
    }

    fn context_window(&self, mut input: Value) -> Answer {
        if let Some(fields) = input.as_object_mut() {
            fields.insert("sessionId".into(), json!(self.id));
        }
        let bridge = self.bridge.clone();
        Box::pin(async move { Ok(bridge.request("session.contextWindow", input).await?) })
    }

    fn close(&self) -> Answer<()> {
        let bridge = self.bridge.clone();
        let params = json!({ "sessionId": self.id });
        Box::pin(async move {
            bridge.request("session.close", params).await?;
            Ok(())
        })
    }
}
