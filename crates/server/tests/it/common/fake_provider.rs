//! A provider that runs in the test process, so own mode's turns run without Node or a model:
//! each turn completes as soon as it starts, with no items of its own, and a session opened
//! again resumes the thread it had, unless that thread broke. It takes the `codex` driver's
//! instances, so a thread on the default `codex` instance runs on it.

use std::sync::{Arc, Mutex, MutexGuard};

use serde_json::{Value, json};
use tern_server::bridge::RpcError;
use tern_server::own::Own;
use tern_server_provider::Registry;
use tern_server_provider::adapter::{Answer, Opened, Operation, ProviderAdapter, SessionRuntime};
use tern_server_provider::error::AdapterError;
use tern_server_provider::event::SessionEvent;
use tern_server_provider::selection_transition::turn_scoped_selection_transition;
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
    /// What the turn was started with: the message, its model selection and policy.
    pub input: Value,
    events: mpsc::Sender<SessionEvent>,
    session_id: String,
    pending: Arc<Mutex<Option<Value>>>,
}

impl Turn {
    pub async fn finish(self, status: &str) -> super::TestResult {
        self.end(status, None).await
    }

    /// Completes the turn with `answer` as what the agent said.
    pub async fn answer(self, answer: &str) -> super::TestResult {
        let id = |kind: &str| format!("fake-{kind}-{}", self.input["runId"]);
        self.send(json!({
            "type": "message.updated", "driver": "codex",
            "message": {
                "createdBy": "agent", "creationSource": "provider", "id": id("message"),
                "threadId": self.thread, "runId": self.input["runId"],
                "nodeId": self.input["rootNodeId"], "role": "assistant", "text": answer,
                "attachments": [], "streaming": false, "createdAt": AT, "updatedAt": AT,
            },
        }))
        .await?;
        self.send(json!({
            "type": "turn_item.updated", "driver": "codex",
            "turnItem": {
                "id": id("item"), "threadId": self.thread, "runId": self.input["runId"],
                "nodeId": self.input["rootNodeId"],
                "providerThreadId": self.input["providerThread"]["id"], "providerTurnId": null,
                "nativeItemRef": null, "parentItemId": null, "ordinal": 1, "status": "completed",
                "title": null, "startedAt": AT, "completedAt": AT, "updatedAt": AT,
                "type": "assistant_message", "messageId": id("message"), "text": answer,
                "streaming": false,
            },
        }))
        .await?;
        self.end("completed", None).await
    }

    /// Asks the user `question` with `options` to choose from, as a provider whose question the
    /// next message answers does. The turn goes on.
    pub async fn ask(&self, id: &str, question: &str, options: &[&str]) -> super::TestResult {
        let (run, root) = (&self.input["runId"], &self.input["rootNodeId"]);
        let provider_thread = &self.input["providerThread"]["id"];
        let node = format!("fake-node-{id}");
        let options = options.iter();
        let options: Vec<Value> = options
            .map(|label| json!({ "label": label, "description": label }))
            .collect();
        let questions = json!([{
            "id": "question-1", "header": "Question", "question": question, "options": options,
        }]);
        for event in [
            json!({"type": "node.updated", "node": {
                "id": node, "threadId": self.thread, "runId": run, "parentNodeId": root,
                "rootNodeId": root, "kind": "user_input_request", "status": "waiting",
                "countsForRun": false, "providerThreadId": provider_thread,
                "providerTurnId": null, "nativeItemRef": null, "runtimeRequestId": id,
                "checkpointScopeId": null, "startedAt": AT, "completedAt": null,
            }}),
            json!({"type": "turn_item.updated", "turnItem": {
                "id": format!("fake-item-{id}"), "threadId": self.thread, "runId": run,
                "nodeId": node, "providerThreadId": provider_thread, "providerTurnId": null,
                "nativeItemRef": null, "parentItemId": null, "ordinal": 1, "status": "waiting",
                "title": null, "startedAt": AT, "completedAt": null, "updatedAt": AT,
                "type": "user_input_request", "requestId": id, "questions": questions,
            }}),
            json!({
                "type": "runtime_request.updated", "threadId": self.thread,
                "runtimeRequest": {
                    "id": id, "nodeId": node, "providerTurnId": null, "nativeRequestRef": null,
                    "kind": "user_input", "status": "pending",
                    "responseCapability": {"type": "message"},
                    "createdAt": AT, "resolvedAt": null,
                },
            }),
        ] {
            let mut event = event;
            event["driver"] = json!("codex");
            self.send(event).await?;
        }
        Ok(())
    }

    /// Ends the turn as a provider that reports `failure` does.
    pub async fn fail(self, failure: Value) -> super::TestResult {
        self.end("failed", Some(failure)).await
    }

    async fn end(self, status: &str, failure: Option<Value>) -> super::TestResult {
        let mut terminal = pending_turn(&self.pending)?
            .take()
            .ok_or_else(|| format!("turn for {} is no longer pending", self.thread))?;
        terminal["status"] = json!(status);
        if let Some(failure) = failure {
            terminal["failure"] = failure;
        }
        self.send(terminal).await
    }

    async fn send(&self, event: Value) -> super::TestResult {
        self.events
            .send(SessionEvent::Event {
                session_id: self.session_id.clone(),
                event,
            })
            .await
            .map_err(|_| format!("fake provider event channel closed for {}", self.thread))?;
        Ok(())
    }
}

fn attach_with(
    own: &Own,
    paused: bool,
    background_wait: bool,
    control: Option<mpsc::UnboundedSender<Turn>>,
) {
    let (events, received) = mpsc::channel(64);
    let adapter = Arc::new(FakeProvider::new(events, paused, background_wait, control));
    own.turns
        .attach(Arc::new(Registry::new().route("codex", adapter)), received);
}

/// Route the test's two Google profiles through the same in-process adapter.
pub fn attach_google(own: &Own) {
    let (events, received) = mpsc::channel(64);
    let mut adapter = FakeProvider::new(events.clone(), false, false, None);
    adapter.driver = "antigravity";
    let registry = Registry::new()
        .route("antigravity", Arc::new(adapter))
        .route(
            "codex",
            Arc::new(FakeProvider::new(events, false, false, None)),
        );
    own.turns.attach(Arc::new(registry), received);
}

/// A model selection on the fake provider.
pub fn selection() -> Value {
    json!({ "instanceId": INSTANCE, "model": "gpt-5.4" })
}

pub(crate) struct FakeProvider {
    driver: &'static str,
    events: mpsc::Sender<SessionEvent>,
    paused: bool,
    control: Option<mpsc::UnboundedSender<Turn>>,
    background_wait: bool,
}

impl FakeProvider {
    pub(crate) fn new(
        events: mpsc::Sender<SessionEvent>,
        paused: bool,
        background_wait: bool,
        control: Option<mpsc::UnboundedSender<Turn>>,
    ) -> Self {
        Self {
            driver: "codex",
            events,
            paused,
            control,
            background_wait,
        }
    }
}

fn missing_input(field: &str) -> AdapterError {
    AdapterError::Failed(RpcError::new(
        RpcError::INVALID_PARAMS,
        format!("fake provider received invalid {field}"),
    ))
}

fn pending_turn(
    pending: &Mutex<Option<Value>>,
) -> Result<MutexGuard<'_, Option<Value>>, AdapterError> {
    pending.lock().map_err(|_| {
        AdapterError::Failed(RpcError::new(
            RpcError::INTERNAL,
            "fake provider turn lock is poisoned",
        ))
    })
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
        Box::pin(async { Ok(turn_scoped_selection_transition()) })
    }

    fn open_session(&self, instance: &str, input: Value) -> Answer<Arc<dyn SessionRuntime>> {
        let instance = instance.to_owned();
        let driver = self.driver;
        let events = self.events.clone();
        let paused = self.paused;
        let control = self.control.clone();
        let background_wait = self.background_wait;
        Box::pin(async move {
            let id = input["providerSessionId"]
                .as_str()
                .ok_or_else(|| missing_input("providerSessionId"))?
                .to_owned();
            let provider_session = [
                ("id", json!(id)),
                ("driver", json!(driver)),
                ("providerInstanceId", json!(instance)),
                ("threadId", input["threadId"].clone()),
                ("status", json!("ready")),
                ("capabilities", json!({})),
                ("extensionStatuses", json!([])),
                ("createdAt", json!(AT)),
                ("updatedAt", json!(AT)),
                ("lastError", Value::Null),
            ]
            .into_iter()
            .map(|(key, value)| (key.into(), value))
            .collect();
            let session: Arc<dyn SessionRuntime> = Arc::new(FakeSession {
                driver,
                id,
                opened: Opened {
                    provider_session,
                    ..Opened::default()
                },
                events,
                paused,
                control,
                background_wait,
                pending_terminal: Arc::default(),
            });
            Ok(session)
        })
    }
}

struct FakeSession {
    driver: &'static str,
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
        let driver = self.driver;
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
                    // One that broke is replaced by another conversation.
                    let fresh = if thread["status"] == "error" {
                        "fresh-"
                    } else {
                        ""
                    };
                    let of = thread["id"].as_str().unwrap_or_default();
                    thread["nativeThreadRef"] = json!({
                        "driver": driver,
                        "nativeId": format!("fake-thread-{fresh}{of}"),
                        "strength": "strong",
                    });
                    thread["status"] = json!("idle");
                    Ok(thread)
                }
                // As every adapter does with a conversation that broke or is on another computer.
                Operation::ResumeThread if input["providerThread"]["status"] == "error" => {
                    Err(AdapterError::Failed(RpcError::new(
                        RpcError::FAILED,
                        "fake provider has no conversation to resume",
                    )))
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
                            "driver": driver,
                            "threadId": input["threadId"],
                            "providerTurn": {
                                "id": turn_id, "providerThreadId": provider_thread_id,
                                "runAttemptId": input["attemptId"], "nodeId": input["rootNodeId"],
                                "nativeTurnRef": {"driver": driver, "nativeId": turn_id, "strength": "strong"},
                                "ordinal": input["providerTurnOrdinal"], "status": status,
                                "startedAt": AT, "completedAt": completed_at,
                            },
                    });
                    let terminal = json!({
                            "type": "turn.terminal", "driver": driver,
                            "status": if paused { "interrupted" } else { "completed" },
                            "providerTurnId": turn_id, "providerThreadId": provider_thread_id,
                            "runOrdinal": input["runOrdinal"], "threadDisposition": "reusable",
                    });
                    let started = SessionEvent::Event {
                        session_id: session_id.clone(),
                        event: turn,
                    };
                    if paused {
                        let started_slot =
                            events.reserve().await.map_err(|_| AdapterError::Closed)?;
                        let mut pending = pending_turn(&pending_terminal)?;
                        if let Some(control) = control {
                            let thread = input["threadId"]
                                .as_str()
                                .ok_or_else(|| missing_input("threadId"))?;
                            control
                                .send(Turn {
                                    thread: thread.to_owned(),
                                    input: input.clone(),
                                    session_id,
                                    events: events.clone(),
                                    pending: pending_terminal.clone(),
                                })
                                .map_err(|_| AdapterError::Closed)?;
                        }
                        *pending = Some(terminal);
                        // A controller cannot take the terminal while this guard is held. Queue
                        // the running event before releasing it, and only after setup succeeds.
                        started_slot.send(started);
                    } else {
                        events
                            .send(started)
                            .await
                            .map_err(|_| AdapterError::Closed)?;
                        events
                            .send(SessionEvent::Event {
                                session_id,
                                event: terminal,
                            })
                            .await
                            .map_err(|_| AdapterError::Closed)?;
                    }
                    Ok(Value::Null)
                }
                Operation::InterruptTurn if paused => {
                    let terminal = {
                        let mut pending = pending_turn(&pending_terminal)?;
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
                // Nothing runs between turns; the session ends its background commands.
                Operation::InterruptTurn if background_wait => Ok(Value::Null),
                Operation::AwaitBackgroundTasks if background_wait => {
                    let mut thread = input["providerThread"].clone();
                    let thread_id = thread["appThreadId"]
                        .as_str()
                        .ok_or_else(|| missing_input("appThreadId"))?;
                    let task_id = format!("{thread_id}-checks");
                    if !input["taskIds"]
                        .as_array()
                        .ok_or_else(|| missing_input("taskIds"))?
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
                                "type": "provider_thread.updated", "driver": driver,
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
        let pending = self.pending_terminal.clone();
        Box::pin(async move {
            pending_turn(&pending)?.take();
            Ok(())
        })
    }
}
