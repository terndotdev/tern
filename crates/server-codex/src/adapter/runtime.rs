use std::sync::Arc;

use serde_json::{Value, json};
use tern_server_provider::adapter::{Answer, Opened, Operation, SessionRuntime};
use tern_server_provider::event::SessionEvent;
use tern_server_provider::{AdapterError, EventSink, ids};
use tokio::sync::{Mutex, broadcast};
use tokio::task::AbortHandle;

use crate::Event;
use crate::methods::{TurnStart, UserInput};
use crate::turns::{Turn, TurnContext};

use super::{NAME, Process, failure, native_error, required, unsupported};

struct State {
    native_thread: Option<String>,
    turn: Option<Turn>,
    closed: bool,
}

struct RuntimeState {
    id: String,
    instance: String,
    process: Arc<Process>,
    state: Mutex<State>,
}

pub(super) struct Runtime {
    shared: Arc<RuntimeState>,
    opened: Opened,
    reader: Arc<AbortHandle>,
}

impl Runtime {
    pub(super) fn new(
        id: String,
        instance: String,
        process: Arc<Process>,
        opened: Opened,
        sink: EventSink,
    ) -> Arc<Self> {
        let mut events = process.events.resubscribe();
        let shared = Arc::new(RuntimeState {
            id,
            instance,
            process,
            state: Mutex::new(State {
                native_thread: None,
                turn: None,
                closed: false,
            }),
        });
        let state = Arc::downgrade(&shared);
        let session_id = shared.id.clone();
        let reader = tokio::spawn(async move {
            let error = loop {
                match events.recv().await {
                    Ok(event) => {
                        let Some(runtime) = state.upgrade() else { return };
                        let Event::Notification { method, params } = event.as_ref() else { continue };
                        let projected = {
                            let mut state = runtime.state.lock().await;
                            if state.native_thread.as_deref() != params["threadId"].as_str() {
                                continue;
                            }
                            let Some(turn) = state.turn.as_mut() else { continue };
                            let event = Event::Notification { method: method.clone(), params: params.clone() };
                            turn.handle(event, jiff::Timestamp::now())
                        };
                        for item in projected {
                            if sink.send(SessionEvent::Event { session_id: session_id.clone(), event: item.encode() }).await.is_err() {
                                return;
                            }
                        }
                    }
                    Err(broadcast::error::RecvError::Closed) => break None,
                    Err(broadcast::error::RecvError::Lagged(_)) => break Some(json!({
                        "class": "provider_error", "message": "The Codex event stream exceeded its buffer.",
                        "code": null, "retryable": null,
                    })),
                }
            };
            let _ = sink.send(SessionEvent::Ended { session_id, error }).await;
        }).abort_handle();
        Arc::new(Self {
            shared,
            opened,
            reader: Arc::new(reader),
        })
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        self.reader.abort();
    }
}

impl SessionRuntime for Runtime {
    fn adapter(&self) -> &'static str {
        NAME
    }
    fn id(&self) -> &str {
        &self.shared.id
    }
    fn opened(&self) -> &Opened {
        &self.opened
    }

    fn supports(&self, operation: Operation) -> bool {
        matches!(
            operation,
            Operation::EnsureThread
                | Operation::ResumeThread
                | Operation::StartTurn
                | Operation::UnloadThread
        )
    }

    fn run(&self, op: Operation, input: Value) -> Answer {
        let runtime = self.shared.clone();
        Box::pin(async move {
            let mut state = runtime.state.lock().await;
            if state.closed {
                return Err(AdapterError::Closed);
            }
            match op {
                Operation::EnsureThread | Operation::ResumeThread => {
                    runtime.load(&mut state, op, &input).await
                }
                Operation::StartTurn => runtime.start(&mut state, &input).await,
                Operation::UnloadThread => runtime.unload(&mut state).await.map(|()| Value::Null),
                _ => Err(unsupported(&format!(
                    "The Rust Codex adapter does not support {} yet.",
                    op.method()
                ))),
            }
        })
    }

    fn context_window(&self, _: Value) -> Answer {
        Box::pin(async { Ok(json!({"window": null, "reuse": false})) })
    }

    fn close(&self) -> Answer<()> {
        let runtime = self.shared.clone();
        let reader = self.reader.clone();
        Box::pin(async move {
            let mut state = runtime.state.lock().await;
            if state.closed {
                return Ok(());
            }
            state.closed = true;
            let outcome = runtime.unload(&mut state).await;
            reader.abort();
            outcome
        })
    }
}

impl RuntimeState {
    async fn load(
        &self,
        state: &mut State,
        op: Operation,
        input: &Value,
    ) -> Result<Value, AdapterError> {
        let cwd = required(&input["runtimePolicy"], "cwd")?.to_owned();
        let source = if op == Operation::ResumeThread {
            &input["providerThread"]
        } else {
            &input["existingProviderThread"]
        };
        let thread = if op == Operation::ResumeThread {
            let native = required(&source["nativeThreadRef"], "nativeId")?;
            self.process.session.resume_thread(native, cwd).await
        } else {
            self.process.session.start_thread(cwd).await
        }
        .map_err(native_error)?;
        state.native_thread = Some(thread.id.clone());
        let mut result = source.as_object().cloned().unwrap_or_default();
        if op == Operation::EnsureThread {
            let replacing = input["forceNew"] == true && source["id"].is_string();
            if !replacing {
                result.insert("id".into(), json!(ids::provider_thread(NAME, &thread.id)));
            }
            let time = |value: Option<i64>| {
                value
                    .and_then(|value| jiff::Timestamp::from_second(value).ok())
                    .map(|value| format!("{value:.3}"))
            };
            let created =
                time(thread.created_at).unwrap_or_else(|| format!("{:.3}", jiff::Timestamp::now()));
            result.insert("createdAt".into(), json!(created));
            result.insert(
                "updatedAt".into(),
                json!(time(thread.updated_at).unwrap_or(created)),
            );
        }
        result.insert("driver".into(), json!(NAME));
        result.insert("providerInstanceId".into(), json!(self.instance));
        result.insert("appThreadId".into(), json!(required(input, "threadId")?));
        result.insert("providerSessionId".into(), json!(self.id));
        result.insert(
            "nativeThreadRef".into(),
            json!({"driver": NAME, "nativeId": thread.id, "strength": "strong"}),
        );
        result.insert("status".into(), json!("idle"));
        Ok(Value::Object(result))
    }

    async fn unload(&self, state: &mut State) -> Result<(), AdapterError> {
        if let Some(native) = &state.native_thread {
            self.process
                .session
                .close_thread(native)
                .await
                .map_err(native_error)?;
        }
        state.turn = None;
        state.native_thread = None;
        Ok(())
    }

    async fn start(&self, state: &mut State, input: &Value) -> Result<Value, AdapterError> {
        let native = state
            .native_thread
            .clone()
            .ok_or_else(|| failure("No native Codex thread is loaded."))?;
        let provider = &input["providerThread"];
        if provider["nativeThreadRef"]["nativeId"] != native {
            return Err(failure("The turn does not match the loaded Codex thread."));
        }
        let policy = &input["runtimePolicy"];
        if policy["interactionMode"] == "plan" {
            return Err(unsupported(
                "Plan mode is not available on the opt-in Rust Codex adapter yet.",
            ));
        }
        let (approval_policy, sandbox_policy, reviewer) = match required(policy, "runtimeMode")? {
            "approval-required" => (json!("untrusted"), "readOnly", "user"),
            "auto-accept-edits" => (json!("on-request"), "workspaceWrite", "user"),
            "auto" => (json!("on-request"), "workspaceWrite", "auto_review"),
            "full-access" => (
                json!({"granular": {
                    "mcp_elicitations": true, "request_permissions": false, "rules": false,
                    "sandbox_approval": false, "skill_approval": false,
                }}),
                "dangerFullAccess",
                "user",
            ),
            _ => return Err(failure("Unsupported Codex runtime mode.")),
        };
        let message = &input["message"];
        if message["attachments"]
            .as_array()
            .is_some_and(|files| !files.is_empty())
        {
            return Err(unsupported(
                "Attachments are not available on the opt-in Rust Codex adapter yet.",
            ));
        }
        let selection = &input["modelSelection"];
        let effort = selection["options"]
            .as_array()
            .and_then(|options| {
                options
                    .iter()
                    .find(|option| option["id"] == "reasoningEffort")
            })
            .and_then(|option| option["value"].as_str())
            .map(str::to_owned);
        let context = TurnContext {
            native_thread_id: native.clone(),
            thread_id: required(input, "threadId")?.to_owned(),
            run_id: required(input, "runId")?.to_owned(),
            run_attempt_id: required(input, "attemptId")?.to_owned(),
            root_node_id: required(input, "rootNodeId")?.to_owned(),
            provider_thread_id: required(provider, "id")?.to_owned(),
            run_ordinal: input["runOrdinal"]
                .as_u64()
                .ok_or_else(|| failure("Missing Codex run ordinal."))?,
            provider_turn_ordinal: input["providerTurnOrdinal"]
                .as_u64()
                .ok_or_else(|| failure("Missing Codex turn ordinal."))?,
        };
        let started = self
            .process
            .session
            .start_turn(TurnStart {
                thread_id: native,
                input: vec![UserInput::Text {
                    text: message["text"].as_str().unwrap_or_default().to_owned(),
                }],
                cwd: required(policy, "cwd")?.to_owned(),
                model: required(selection, "model")?.to_owned(),
                approval_policy,
                sandbox_policy: json!({"type": sandbox_policy}),
                approvals_reviewer: reviewer.to_owned(),
                summary: "auto".to_owned(),
                effort,
            })
            .await
            .map_err(native_error)?;
        state.turn = Some(Turn::new(context, &started.turn));
        Ok(Value::Null)
    }
}
