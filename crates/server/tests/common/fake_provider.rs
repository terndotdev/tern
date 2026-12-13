//! A provider that runs in the test process, so own mode's turns run without Node or a model:
//! each turn completes as soon as it starts, with no items of its own, and a session opened
//! again resumes the thread it had. It takes the `codex`
//! driver's instances, so a thread on the default `codex` instance runs on it.

use std::sync::{Arc, Mutex};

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
    attach_with(own, false, false, None);
}

/// Keeps turns running until the adapter receives an interrupt.
pub fn attach_paused(own: &Own) {
    attach_with(own, true, false, None);
}

/// Completes the turn while a synthetic background command remains live in its session.
pub fn attach_with_background_wait(own: &Own) {
    attach_with(own, false, true, None);
}

/// Let a test end each turn independently, including turns started by completion wakes.
pub fn controlled(own: &Own) -> mpsc::UnboundedReceiver<Turn> {
    let (send, receive) = mpsc::unbounded_channel();
    attach_with(own, true, false, Some(send));
    receive
}

pub struct Turn {
    pub thread: String,
    events: mpsc::Sender<SessionEvent>,
    session_id: String,
    pending: Arc<Mutex<Option<Value>>>,
}

impl Turn {
    pub async fn finish(self, status: &str) {
        let mut terminal = self
            .pending
            .lock()
            .unwrap()
            .take()
            .expect("turn is still pending");
        terminal["status"] = json!(status);
        self.events
            .send(SessionEvent::Event {
                session_id: self.session_id,
                event: terminal,
            })
            .await
            .unwrap();
    }
}

fn attach_with(
    own: &Own,
    paused: bool,
    background_wait: bool,
    control: Option<mpsc::UnboundedSender<Turn>>,
) {
    let (events, received) = mpsc::channel(64);
    let adapter = Arc::new(FakeProvider {
        events,
        paused,
        control,
        background_wait,
    });
    own.turns
        .attach(Arc::new(Registry::new().route("codex", adapter)), received);
}

/// A model selection on the fake provider.
pub fn selection() -> Value {
    json!({ "instanceId": INSTANCE, "model": "gpt-5.4" })
}

struct FakeProvider {
    events: mpsc::Sender<SessionEvent>,
    paused: bool,
    control: Option<mpsc::UnboundedSender<Turn>>,
    background_wait: bool,
}

impl ProviderAdapter for FakeProvider {
    fn name(&self) -> &'static str {
        "fake"
    }

    fn capabilities(&self, _: &str) -> Answer {
        let background_wait = self.background_wait;
        Box::pin(async move {
            Ok(if background_wait {
                json!({"tools": {"supportsBackgroundWait": true}})
            } else {
                json!({})
            })
        })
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
            paused: self.paused,
            control: self.control.clone(),
            background_wait: self.background_wait,
            pending_terminal: Arc::default(),
        });
        Box::pin(async move { Ok(session) })
    }
}

struct FakeSession {
    id: String,
    opened: Opened,
    events: mpsc::Sender<SessionEvent>,
    paused: bool,
    control: Option<mpsc::UnboundedSender<Turn>>,
    background_wait: bool,
    pending_terminal: Arc<Mutex<Option<Value>>>,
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
            || (self.background_wait && operation == Operation::AwaitBackgroundTasks)
    }

    fn run(&self, operation: Operation, input: Value) -> Answer {
        let session_id = self.id.clone();
        let events = self.events.clone();
        let paused = self.paused;
        let control = self.control.clone();
        let background_wait = self.background_wait;
        let pending_terminal = self.pending_terminal.clone();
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
                    let (status, completed_at) = if paused {
                        ("running", Value::Null)
                    } else {
                        ("completed", json!(AT))
                    };
                    let turn = json!({
                            "type": "provider_turn.updated",
                            "driver": "codex",
                            "threadId": input["threadId"],
                            "providerTurn": {
                                "id": turn_id, "providerThreadId": provider_thread_id,
                                "runAttemptId": input["attemptId"], "nodeId": input["rootNodeId"],
                                "nativeTurnRef": {"driver": "codex", "nativeId": turn_id, "strength": "strong"},
                                "ordinal": input["providerTurnOrdinal"], "status": status,
                                "startedAt": AT, "completedAt": completed_at,
                            },
                    });
                    let terminal = json!({
                            "type": "turn.terminal", "driver": "codex",
                            "status": if paused { "interrupted" } else { "completed" },
                            "providerTurnId": turn_id, "providerThreadId": provider_thread_id,
                            "runOrdinal": input["runOrdinal"], "threadDisposition": "reusable",
                    });
                    let terminal = if paused {
                        *pending_terminal.lock().unwrap() = Some(terminal);
                        None
                    } else {
                        Some(terminal)
                    };
                    events
                        .send(SessionEvent::Event {
                            session_id: session_id.clone(),
                            event: turn,
                        })
                        .await
                        .map_err(|_| AdapterError::Closed)?;
                    if let Some(control) = control {
                        control
                            .send(Turn {
                                thread: input["threadId"].as_str().unwrap().to_owned(),
                                session_id: session_id.clone(),
                                events: events.clone(),
                                pending: pending_terminal,
                            })
                            .map_err(|_| AdapterError::Closed)?;
                    }
                    if let Some(event) = terminal {
                        events
                            .send(SessionEvent::Event { session_id, event })
                            .await
                            .map_err(|_| AdapterError::Closed)?;
                    }
                    Ok(Value::Null)
                }
                Operation::InterruptTurn if paused => {
                    let terminal = {
                        let mut pending = pending_terminal.lock().unwrap();
                        if !pending.as_ref().is_some_and(|terminal| {
                            terminal["providerTurnId"] == input["providerTurnId"]
                        }) {
                            return Err(AdapterError::Closed);
                        }
                        pending.take().ok_or(AdapterError::Closed)?
                    };
                    events
                        .send(SessionEvent::Event {
                            session_id,
                            event: terminal,
                        })
                        .await
                        .map_err(|_| AdapterError::Closed)?;
                    Ok(Value::Null)
                }
                Operation::AwaitBackgroundTasks if background_wait => {
                    let mut thread = input["providerThread"].clone();
                    let task_id = format!("{}-checks", thread["appThreadId"].as_str().unwrap());
                    if !input["taskIds"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|id| id.as_str() == Some(&task_id))
                    {
                        return Ok(json!({ "matched": [] }));
                    }
                    let mut task = json!({
                        "taskId": task_id, "kind": "command", "description": "Synthetic checks",
                    });
                    if input["awaited"] == true {
                        task["awaited"] = json!(true);
                    }
                    thread["pendingBackgroundTasks"] = json!([task]);
                    events
                        .send(SessionEvent::Event {
                            session_id,
                            event: json!({
                                "type": "provider_thread.updated", "driver": "codex",
                                "sessionScoped": true, "providerThread": thread,
                            }),
                        })
                        .await
                        .map_err(|_| AdapterError::Closed)?;
                    Ok(json!({ "matched": [task_id] }))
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
