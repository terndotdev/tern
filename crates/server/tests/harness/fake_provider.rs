//! A provider that runs in the test process, so own mode's turns run without Node or a model:
//! each turn completes as soon as it starts, with no items of its own, and a session opened
//! again resumes the thread it had. It takes the `codex`
//! driver's instances, so a thread on the default `codex` instance runs on it.

use std::sync::Arc;

use serde_json::{Value, json};
use tern_server::own::Own;
use tern_server_provider::Registry;
use tern_server_provider::adapter::{Answer, Opened, Operation, ProviderAdapter, SessionRuntime};
use tern_server_provider::error::AdapterError;
use tern_server_provider::event::SessionEvent;
use tokio::sync::mpsc;

/// The instance a thread names to run on the fake provider.
pub const INSTANCE: &str = "codex";

const AT: &str = "2026-12-10T00:00:00.000Z";

/// Runs `own`'s turns on the fake provider. Text generation stays without a router, so a title
/// or branch name it would generate fails as it does when no provider can run it, and nothing
/// reaches a real CLI.
pub fn attach(own: &Own) {
    let (events, received) = mpsc::channel(64);
    let adapter = Arc::new(FakeProvider { events });
    own.turns
        .attach(Arc::new(Registry::new().route("codex", adapter)), received);
}

/// A model selection on the fake provider.
pub fn selection() -> Value {
    json!({ "instanceId": INSTANCE, "model": "gpt-5.4" })
}

struct FakeProvider {
    events: mpsc::Sender<SessionEvent>,
}

impl ProviderAdapter for FakeProvider {
    fn name(&self) -> &'static str {
        "fake"
    }

    fn capabilities(&self, _: &str) -> Answer {
        Box::pin(async { Ok(json!({})) })
    }

    fn plan_selection_transition(&self, _: &str, _: Value) -> Answer {
        Box::pin(async { Ok(json!({})) })
    }

    fn open_session(&self, _: &str, input: Value) -> Answer<Arc<dyn SessionRuntime>> {
        let id = input["providerSessionId"].as_str().unwrap().to_owned();
        let opened = Opened {
            provider_session: json!({
                "id": id,
                "driver": "codex",
                "providerInstanceId": INSTANCE,
                "threadId": input["threadId"],
                "status": "ready",
                "capabilities": {},
                "extensionStatuses": [],
                "createdAt": AT,
                "updatedAt": AT,
                "lastError": null,
            })
            .as_object()
            .unwrap()
            .clone(),
            ..Opened::default()
        };
        let session: Arc<dyn SessionRuntime> = Arc::new(FakeSession {
            id,
            opened,
            events: self.events.clone(),
        });
        Box::pin(async move { Ok(session) })
    }
}

struct FakeSession {
    id: String,
    opened: Opened,
    events: mpsc::Sender<SessionEvent>,
}

impl SessionRuntime for FakeSession {
    fn adapter(&self) -> &'static str {
        "fake"
    }

    fn id(&self) -> &str {
        &self.id
    }

    fn opened(&self) -> &Opened {
        &self.opened
    }

    fn supports(&self, operation: Operation) -> bool {
        operation.required()
    }

    fn run(&self, operation: Operation, input: Value) -> Answer {
        let session_id = self.id.clone();
        let events = self.events.clone();
        Box::pin(async move {
            match operation {
                Operation::EnsureThread => {
                    let mut thread = input["existingProviderThread"].clone();
                    thread["providerSessionId"] = json!(session_id);
                    thread["nativeThreadRef"] = json!({
                        "driver": "codex",
                        "nativeId": format!("fake-thread-{}", input["threadId"].as_str().unwrap_or_default()),
                        "strength": "strong",
                    });
                    thread["status"] = json!("idle");
                    Ok(thread)
                }
                // A session opened again picks up the thread it had.
                Operation::ResumeThread => {
                    let mut thread = input["providerThread"].clone();
                    thread["providerSessionId"] = json!(session_id);
                    thread["status"] = json!("idle");
                    Ok(thread)
                }
                Operation::StartTurn => {
                    let provider_thread_id = &input["providerThread"]["id"];
                    let turn_id = format!(
                        "fake-turn-{}-{}",
                        input["threadId"].as_str().unwrap_or_default(),
                        input["providerTurnOrdinal"]
                    );
                    for event in [
                        json!({
                            "type": "provider_turn.updated",
                            "driver": "codex",
                            "threadId": input["threadId"],
                            "providerTurn": {
                                "id": turn_id, "providerThreadId": provider_thread_id,
                                "runAttemptId": input["attemptId"], "nodeId": input["rootNodeId"],
                                "nativeTurnRef": {"driver": "codex", "nativeId": turn_id, "strength": "strong"},
                                "ordinal": input["providerTurnOrdinal"], "status": "completed",
                                "startedAt": AT, "completedAt": AT,
                            },
                        }),
                        json!({
                            "type": "turn.terminal", "driver": "codex", "status": "completed",
                            "providerTurnId": turn_id, "providerThreadId": provider_thread_id,
                            "runOrdinal": input["runOrdinal"], "threadDisposition": "reusable",
                        }),
                    ] {
                        events
                            .send(SessionEvent::Event {
                                session_id: session_id.clone(),
                                event,
                            })
                            .await
                            .map_err(|_| AdapterError::Closed)?;
                    }
                    Ok(Value::Null)
                }
                _ => Err(AdapterError::Closed),
            }
        })
    }

    fn context_window(&self, _: Value) -> Answer {
        Box::pin(async { Ok(json!({"window": null, "reuse": false})) })
    }

    fn close(&self) -> Answer<()> {
        Box::pin(async { Ok(()) })
    }
}
