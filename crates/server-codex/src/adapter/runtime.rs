use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use tern_server_bridge::codec::RpcError;
use tern_server_provider::adapter::{Answer, Opened, Operation, ProcessRoot, SessionRuntime};
use tern_server_provider::event::{SessionEvent, TurnTerminal};
use tern_server_provider::{AdapterError, EventSink, ProviderEvent, ids};
use tokio::sync::{Mutex, Notify, broadcast, mpsc, oneshot, watch};
use tokio::task::AbortHandle;

use crate::Event;
use crate::failure::{awaits_reset, refused_by_limit, set_reset_at};
use crate::methods::{
    CollaborationMode, CollaborationSettings, CompactStart, InteractionMode, NativeTurn,
    ThreadResume, ThreadStart, TurnStart,
};
use crate::turns::{Access, Turn, TurnContext};

use super::mcp_sign_in::Notices;
use super::requests::{self, Requests, invalid};
use super::thread_config::ThreadConfig;
use super::{
    NAME, Process, ResolveAttachment, failure, native_error, required, resume_error, unsupported,
};
use super::{history, prompt};

mod handoff;
mod stop;
pub(super) use handoff::with_handoff;
pub(super) use stop::StopLimits;

struct State {
    running: Option<crate::provider::managed::Running>,
    native_thread: Option<String>,
    /// A Stop closed the native thread, which the next turn resumes first.
    reopen: bool,
    turn: Option<Turn>,
    compacting: Option<(TurnContext, oneshot::Sender<()>)>,
    closed: bool,
    requests: Requests,
    mcp_notices: Notices,
}

struct RuntimeState {
    id: String,
    instance: String,
    cwd: String,
    process: Arc<Process>,
    inputs: Inputs,
    state: Mutex<State>,
    /// Wakes when the turn stops running.
    turn_end: Notify,
    /// Events tern makes itself, read as Codex's are.
    local: mpsc::UnboundedSender<Event>,
    /// Whether the session reported its end.
    ended: watch::Sender<bool>,
}

#[derive(Clone)]
pub(super) struct Inputs {
    pub thread_config: ThreadConfig,
    pub resolve_attachment: ResolveAttachment,
    pub stop_limits: StopLimits,
}

/// A failed turn's terminal while Codex is asked when its usage limit resets.
type HeldTerminal = Pin<Box<dyn Future<Output = ProviderEvent> + Send>>;

/// An event whose usage limit, if it ends a turn with one, has its reset or waits for it.
enum Reset {
    Known(ProviderEvent),
    Unknown(HeldTerminal),
}

pub(super) struct Runtime {
    shared: Arc<RuntimeState>,
    opened: Opened,
    reader: Arc<AbortHandle>,
}

impl Runtime {
    fn supports_operation(operation: Operation) -> bool {
        matches!(
            operation,
            Operation::EnsureThread
                | Operation::ResumeThread
                | Operation::ReadThreadSnapshot
                | Operation::RollbackThread
                | Operation::ForkThread
                | Operation::CompactThread
                | Operation::SteerTurn
                | Operation::InterruptTurn
                | Operation::RespondToRuntimeRequest
                | Operation::StartTurn
                | Operation::UnloadThread
                | Operation::McpSignIn
        )
    }

    pub(super) fn new(
        id: String,
        instance: String,
        cwd: String,
        process: Arc<Process>,
        opened: Opened,
        sink: EventSink,
        inputs: Inputs,
    ) -> Arc<Self> {
        let mut events = process.events.resubscribe();
        let (local, mut made) = mpsc::unbounded_channel();
        let shared = Arc::new(RuntimeState {
            id,
            instance,
            cwd,
            process,
            inputs,
            state: Mutex::new(State {
                running: None,
                native_thread: None,
                reopen: false,
                turn: None,
                compacting: None,
                closed: false,
                requests: Requests::new(),
                mcp_notices: Notices::default(),
            }),
            turn_end: Notify::new(),
            local,
            ended: watch::Sender::new(false),
        });
        let state = Arc::downgrade(&shared);
        let session_id = shared.id.clone();
        let reader = tokio::spawn(async move {
            let send = async |event: ProviderEvent| {
                let event = SessionEvent::Event {
                    session_id: session_id.clone(),
                    event: event.encode(),
                };
                sink.send(event).await.is_ok()
            };
            // A terminal waiting for its limit's reset. Codex's other events are read meanwhile,
            // since the channel they come on is bounded.
            let mut held: Option<HeldTerminal> = None;
            let error = loop {
                let received = tokio::select! {
                    Some(terminal) = async {
                        match held.as_mut() {
                            Some(terminal) => Some(terminal.await),
                            None => None,
                        }
                    }, if held.is_some() => {
                        held = None;
                        if !send(terminal).await {
                            return;
                        }
                        continue;
                    }
                    Some(event) = made.recv() => Ok(Arc::new(event)),
                    received = events.recv() => received,
                };
                match received {
                    Ok(event) => {
                        let Some(runtime) = state.upgrade() else {
                            return;
                        };
                        let events = runtime.project(event.as_ref()).await;
                        let retire = runtime.process.shadow.is_some()
                            && events
                                .iter()
                                .any(|event| matches!(event, ProviderEvent::TurnTerminal(_)));
                        if retire {
                            // Close the native thread before announcing idle. A later turn
                            // must reopen this exact thread under a fresh home lease.
                            let mut state = runtime.state.lock().await;
                            runtime.retire(&mut state).await;
                        }
                        for event in events {
                            match runtime.with_reset(event) {
                                Reset::Known(event) => {
                                    if !send(event).await {
                                        return;
                                    }
                                }
                                Reset::Unknown(terminal) => {
                                    if let Some(earlier) = held.replace(terminal)
                                        && !send(earlier.await).await
                                    {
                                        return;
                                    }
                                }
                            }
                        }
                        if retire {
                            if let Some(terminal) = held.take() {
                                send(terminal.await).await;
                            }
                            return;
                        }
                    }
                    Err(broadcast::error::RecvError::Closed) => break None,
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        break Some(json!({
                            "class": "provider_error",
                            "message": "The Codex event stream exceeded its buffer.",
                            "code": null, "retryable": null,
                        }));
                    }
                }
            };
            // The turn ended before the stream did, and says why better than the stream can.
            if let Some(terminal) = held
                && !send(terminal.await).await
            {
                return;
            }
            if let Some(runtime) = state.upgrade() {
                runtime.process.release(&runtime.id);
                let mut state = runtime.state.lock().await;
                state.running = None;
                state.compacting = None;
                state.requests.cancel(&runtime.process.session).await;
                let retried = state.turn.as_mut().and_then(|turn| {
                    turn.retry_stopped("interrupted", &format!("{:.3}", jiff::Timestamp::now()))
                });
                drop(state);
                // No notice will end the row of a request Codex was retrying.
                if let Some(row) = retried
                    && !send(row).await
                {
                    return;
                }
            }
            let _ = sink.send(SessionEvent::Ended { session_id, error }).await;
            if let Some(runtime) = state.upgrade() {
                runtime.ended.send_replace(true);
            }
        })
        .abort_handle();
        let runtime = Arc::new(Self {
            shared,
            opened,
            reader: Arc::new(reader),
        });
        if runtime.shared.process.shadow.is_some() {
            // Opening a session need not be followed by a turn. Don't let a
            // preloaded thread block terminal login indefinitely.
            let idle = Arc::downgrade(&runtime);
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_secs(60)).await;
                if let Some(runtime) = idle.upgrade() {
                    runtime.release_idle_shadow().await;
                }
            });
        }
        runtime
    }

    async fn release_idle_shadow(&self) {
        let mut state = self.shared.state.lock().await;
        if !state.closed && state.compacting.is_none() && state.turn.is_none() {
            self.reader.abort();
            self.shared.retire(&mut state).await;
        }
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        self.shared.process.mcp_sign_ins.close(&self.shared.id);
        self.shared.process.release(&self.shared.id);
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

    fn process_root(&self) -> Option<ProcessRoot> {
        let process = &self.shared.process;
        if !process.live.load(std::sync::atomic::Ordering::Acquire)
            || !process
                .owners()
                .values()
                .any(|session| session == &self.shared.id)
        {
            return None;
        }
        let pid = process.session.client().pid()?;
        Some(ProcessRoot { pid, shared: true })
    }

    fn supports(&self, operation: Operation) -> bool {
        Self::supports_operation(operation)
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
                Operation::SteerTurn => runtime.steer(&mut state, &input).await,
                Operation::InterruptTurn => {
                    // Its turn's events are read while it waits.
                    drop(state);
                    runtime.interrupt(&input).await
                }
                Operation::RespondToRuntimeRequest => {
                    state
                        .requests
                        .respond(&runtime.process.session, input)
                        .await
                }
                Operation::ReadThreadSnapshot => {
                    history::read(&runtime.process.session, &input).await
                }
                Operation::RollbackThread => {
                    history::rollback(
                        &runtime.process.session,
                        &input,
                        &runtime.cwd,
                        &runtime.inputs.thread_config,
                    )
                    .await
                }
                Operation::ForkThread => {
                    if state.native_thread.is_some() {
                        return Err(failure(
                            "The Codex fork requires an unloaded destination session.",
                        ));
                    }
                    let (id, thread) = history::fork(
                        &runtime.process.session,
                        &input,
                        &runtime.id,
                        &runtime.instance,
                        &runtime.cwd,
                        &runtime.inputs.thread_config,
                    )
                    .await?;
                    runtime.process.claim(id.clone(), &runtime.id);
                    state.native_thread = Some(id);
                    Ok(thread)
                }
                Operation::CompactThread => {
                    runtime.reopen(&mut state, &input).await?;
                    let started = runtime.compact(&mut state, &input).await?;
                    drop(state);
                    if !matches!(
                        tokio::time::timeout(Duration::from_secs(30), started).await,
                        Ok(Ok(()))
                    ) {
                        let mut state = runtime.state.lock().await;
                        if state.compacting.as_ref().is_some_and(|(context, _)| {
                            input["attemptId"] == context.run_attempt_id
                        }) {
                            state.running = None;
                            state.compacting = None;
                        }
                        return Err(failure("Codex did not start compaction."));
                    }
                    Ok(Value::Null)
                }
                Operation::McpSignIn => {
                    let native = required(&input["providerThread"]["nativeThreadRef"], "nativeId")?;
                    if state.native_thread.as_deref() != Some(native)
                        || runtime.process.owners().get(native) != Some(&runtime.id)
                    {
                        return Err(tern_server_provider::adapter_error::session_stopped(NAME)
                            .into_adapter_error());
                    }
                    drop(state);
                    runtime
                        .process
                        .mcp_sign_ins
                        .run(&runtime.process.session, &runtime.id, native, &input)
                        .await
                }
                Operation::StartTurn => {
                    runtime.reopen(&mut state, &input).await?;
                    runtime.start(&mut state, &input).await
                }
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

/// When the turn's usage limit resets, from what Codex said of the account's limits so far.
fn set_terminal_reset(process: &Process, terminal: &mut TurnTerminal, failed_at: jiff::Timestamp) {
    if let Some(failure) = &mut terminal.failure {
        let snapshot = process.rate_limits();
        set_reset_at(failure, snapshot.as_ref(), failed_at, &process.zone);
    }
}

impl RuntimeState {
    async fn retire(&self, state: &mut State) {
        if let Some(native) = &state.native_thread
            && self.process.session.close_thread(native).await.is_err()
        {
            // Don't resume from a native thread whose close was not confirmed.
            state.native_thread = None;
        }
        state.closed = true;
        self.process.release(&self.id);
        self.process.session.client().stop();
    }

    /// Puts the reset on a turn its usage limit ended. A run's first request can be refused
    /// before Codex reports the account's limits, so a reset still unknown is asked for.
    fn with_reset(&self, event: ProviderEvent) -> Reset {
        let ProviderEvent::TurnTerminal(mut terminal) = event else {
            return Reset::Known(event);
        };
        let failed_at = jiff::Timestamp::now();
        set_terminal_reset(&self.process, &mut terminal, failed_at);
        if !terminal.failure.as_ref().is_some_and(awaits_reset) {
            return Reset::Known(ProviderEvent::TurnTerminal(terminal));
        }
        let process = self.process.clone();
        Reset::Unknown(Box::pin(async move {
            process.read_usage_soon().await;
            set_terminal_reset(&process, &mut terminal, failed_at);
            ProviderEvent::TurnTerminal(terminal)
        }))
    }

    /// The error of a turn the app-server refused to start, which says so when the usage limit
    /// is why.
    async fn refused(&self, error: crate::Error) -> AdapterError {
        let crate::Error::Rpc(reply) = &error else {
            return native_error(error);
        };
        let Some(Value::Object(mut failure)) = refused_by_limit(reply) else {
            return native_error(error);
        };
        let failed_at = jiff::Timestamp::now();
        let reset = |failure: &mut _| {
            let snapshot = self.process.rate_limits();
            set_reset_at(failure, snapshot.as_ref(), failed_at, &self.process.zone);
        };
        reset(&mut failure);
        if awaits_reset(&failure) {
            self.process.read_usage_soon().await;
            reset(&mut failure);
        }
        let message = failure["message"].as_str().unwrap_or_default();
        let mut refused = RpcError::new(RpcError::FAILED, message);
        refused.data = Some(json!({ "providerFailure": failure }));
        AdapterError::Failed(refused)
    }

    async fn project(&self, event: &Event) -> Vec<ProviderEvent> {
        let mut state = self.state.lock().await;
        let State {
            running,
            native_thread,
            turn,
            compacting,
            requests,
            mcp_notices,
            ..
        } = &mut *state;
        match event {
            Event::Notification { method, params }
                if native_thread.as_deref().is_some_and(|id| {
                    params["threadId"] == id && self.process.owners().get(id) == Some(&self.id)
                }) =>
            {
                let now = jiff::Timestamp::now();
                if method == "mcpServer/startupStatus/updated" {
                    mcp_notices.update(params);
                    return turn
                        .as_mut()
                        .filter(|turn| turn.owns_request(None))
                        .map_or_else(Vec::new, |turn| mcp_notices.emit(turn, now));
                }
                if compacting.is_some()
                    && matches!(method.as_str(), "turn/started" | "turn/completed")
                    && let Ok(native) = serde_json::from_value::<NativeTurn>(params["turn"].clone())
                    && turn
                        .as_ref()
                        .is_none_or(|previous| !previous.has_native_id(&native.id))
                    && let Some((context, started)) = compacting.take()
                {
                    *turn = Some(Turn::new(context, &native));
                    let _ = started.send(());
                }
                let Some(turn) = turn.as_mut() else {
                    return Vec::new();
                };
                let was_active = turn.owns_request(None);
                let mut events = turn.handle(
                    Event::Notification {
                        method: method.clone(),
                        params: params.clone(),
                    },
                    now,
                );
                if turn.owns_request(None) {
                    events.extend(mcp_notices.emit(turn, now));
                }
                if compacting.is_none() && !turn.owns_request(None) {
                    *running = None;
                }
                if was_active && !turn.owns_request(None) {
                    self.turn_end.notify_waiters();
                    requests.cancel(&self.process.session).await;
                }
                events
            }
            Event::Request { id, method, params } => {
                let thread = params["threadId"]
                    .as_str()
                    .or_else(|| params["conversationId"].as_str());
                if thread.is_none()
                    || native_thread.as_deref() != thread
                    || self.process.owners().get(thread.unwrap_or_default()) != Some(&self.id)
                {
                    return Vec::new();
                }
                if method == "mcpServer/elicitation/request"
                    && (!requests::supports_elicitation(params)
                        || !turn
                            .as_ref()
                            .is_some_and(|turn| turn.owns_request(params["turnId"].as_str())))
                {
                    let _ = self
                        .process
                        .session
                        .client()
                        .respond(id.clone(), Ok(json!({"action": "cancel"})))
                        .await;
                    return Vec::new();
                }
                let turn = turn
                    .as_mut()
                    .filter(|turn| turn.owns_request(params["turnId"].as_str()));
                if let Some(answer) = turn
                    .as_ref()
                    .and_then(|turn| requests::accepted_unasked(turn.access(), method, params))
                {
                    let _ = self
                        .process
                        .session
                        .client()
                        .respond(id.clone(), Ok(answer))
                        .await;
                    return Vec::new();
                }
                let result = match turn {
                    Some(turn) => requests.open(&self.id, turn, id, method, params),
                    None => Err(invalid("No active Codex turn owns this request.")),
                };
                match result {
                    Ok(events) => events,
                    Err(error) => {
                        let _ = self
                            .process
                            .session
                            .client()
                            .respond(id.clone(), Err(error))
                            .await;
                        Vec::new()
                    }
                }
            }
            _ => Vec::new(),
        }
    }

    async fn steer(&self, state: &mut State, input: &Value) -> Result<Value, AdapterError> {
        let native = required(&input["providerThread"]["nativeThreadRef"], "nativeId")?;
        if state.native_thread.as_deref() != Some(native) {
            return Err(failure(
                "The operation does not match the loaded Codex thread.",
            ));
        }
        let provider_turn = required(input, "providerTurnId")?;
        let Some(turn) = state
            .turn
            .as_ref()
            .and_then(|turn| turn.active_native_id(provider_turn))
        else {
            return Err(failure("The Codex turn is no longer active."));
        };
        let prompt = prompt::build(&input["message"], &self.inputs.resolve_attachment).await?;
        self.process
            .session
            .client()
            .call(crate::methods::TurnSteer {
                thread_id: native.to_owned(),
                expected_turn_id: turn.to_owned(),
                input: prompt,
            })
            .await
            .map_err(native_error)?;
        Ok(Value::Null)
    }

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
        // It broke, or a backup file brought it from another computer: the server starts a fresh
        // one and hands the thread over.
        if op == Operation::ResumeThread && source["status"] == "error" {
            return Err(failure("The native session history is unusable."));
        }
        let app_thread = required(input, "threadId")?;
        let session = &self.process.session;
        let model = input["modelSelection"]["model"].as_str().map(str::to_owned);
        let config = Some(
            self.inputs
                .thread_config
                .for_thread(session, app_thread, &cwd)
                .await,
        );
        let thread = if op == Operation::ResumeThread {
            let native = required(&source["nativeThreadRef"], "nativeId")?;
            session
                .resume_thread_with(ThreadResume {
                    thread_id: native.to_owned(),
                    cwd,
                    exclude_turns: true,
                    model,
                    config,
                })
                .await
                .map_err(|error| resume_error(error, source))?
        } else {
            session
                .start_thread_with(ThreadStart { cwd, model, config })
                .await
                .map_err(native_error)?
        };
        if self.process.shadow.is_some()
            && op == Operation::ResumeThread
            && source["nativeThreadRef"]["nativeId"] != thread.id
        {
            return Err(failure("Codex resumed a different thread."));
        }
        self.process.claim(thread.id.clone(), &self.id);
        state.native_thread = Some(thread.id.clone());
        state.reopen = false;
        let mut result = source.as_object().cloned().unwrap_or_default();
        if op == Operation::EnsureThread {
            let replacing = input["forceNewNativeThread"] == true && source["id"].is_string();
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
        result.insert("appThreadId".into(), json!(app_thread));
        result.insert("providerSessionId".into(), json!(self.id));
        result.insert(
            "nativeThreadRef".into(),
            json!({"driver": NAME, "nativeId": thread.id, "strength": "strong"}),
        );
        result.insert("status".into(), json!("idle"));
        Ok(Value::Object(result))
    }

    async fn unload(&self, state: &mut State) -> Result<(), AdapterError> {
        self.process.mcp_sign_ins.close(&self.id);
        state.requests.cancel(&self.process.session).await;
        if let Some(native) = &state.native_thread {
            self.process
                .session
                .close_thread(native)
                .await
                .map_err(native_error)?;
        }
        state.running = None;
        state.turn = None;
        state.compacting = None;
        // Keep the identity for a retry if the selected process cannot
        // resume this closed managed runtime's thread on the first attempt.
        if !state.closed || !self.process.managed {
            state.native_thread = None;
        }
        state.reopen = false;
        state.mcp_notices = Notices::default();
        self.process.release(&self.id);
        Ok(())
    }

    async fn compact(
        &self,
        state: &mut State,
        input: &Value,
    ) -> Result<oneshot::Receiver<()>, AdapterError> {
        let native = required(&input["providerThread"]["nativeThreadRef"], "nativeId")?;
        if state.native_thread.as_deref() != Some(native) {
            return Err(failure(
                "The compaction does not match the loaded Codex thread.",
            ));
        }
        if state.compacting.is_some()
            || state
                .turn
                .as_ref()
                .is_some_and(|turn| turn.owns_request(None))
        {
            return Err(failure("The Codex thread is already running."));
        }
        let context = turn_context(native, input)?;
        self.process.check_turn().await?;
        let running = self.pin()?;
        let started = self
            .process
            .session
            .client()
            .call(CompactStart {
                thread_id: native.to_owned(),
            })
            .await;
        if let Err(error) = started {
            return Err(self.refused(error).await);
        }
        let (started, confirmation) = oneshot::channel();
        state.running = running;
        state.compacting = Some((context, started));
        Ok(confirmation)
    }

    fn pin(&self) -> Result<Option<crate::provider::managed::Running>, AdapterError> {
        self.process
            .binding
            .as_ref()
            .map(|binding| binding.start().ok_or(AdapterError::Closed))
            .transpose()
    }

    async fn start(&self, state: &mut State, input: &Value) -> Result<Value, AdapterError> {
        if state.compacting.is_some() {
            return Err(failure("The Codex thread is still compacting."));
        }
        let native = state
            .native_thread
            .clone()
            .ok_or_else(|| failure("No native Codex thread is loaded."))?;
        let provider = &input["providerThread"];
        if provider["nativeThreadRef"]["nativeId"] != native {
            return Err(failure("The turn does not match the loaded Codex thread."));
        }
        let policy = &input["runtimePolicy"];
        let mode = match policy["interactionMode"].as_str() {
            Some("plan") => InteractionMode::Plan,
            Some("default") | None => InteractionMode::Default,
            _ => return Err(failure("Unsupported Codex interaction mode.")),
        };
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
        let prompt = prompt::build(&input["message"], &self.inputs.resolve_attachment).await?;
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
        let model = required(selection, "model")?.to_owned();
        let context = turn_context(&native, input)?;
        state.requests.cancel(&self.process.session).await;
        self.process.check_turn().await?;
        let running = self.pin()?;
        let started = self
            .process
            .session
            .start_turn(TurnStart {
                thread_id: native,
                input: prompt,
                cwd: required(policy, "cwd")?.to_owned(),
                model: model.clone(),
                approval_policy,
                sandbox_policy: json!({"type": sandbox_policy}),
                approvals_reviewer: reviewer.to_owned(),
                summary: "auto".to_owned(),
                collaboration_mode: Some(CollaborationMode {
                    mode,
                    settings: CollaborationSettings {
                        model,
                        reasoning_effort: effort.clone(),
                    },
                }),
                effort,
                additional_context: additional_context(policy),
            })
            .await;
        let started = match started {
            Ok(started) => started,
            Err(error) => return Err(self.refused(error).await),
        };
        state.running = running;
        state.turn = Some(Turn::new(context, &started.turn));
        Ok(Value::Null)
    }
}

/// What Codex is told beside the message. Codex keeps the instructions a thread started with, so
/// what can change from turn to turn, as when a thread becomes a project, goes with each turn.
fn additional_context(policy: &Value) -> Option<serde_json::Map<String, Value>> {
    let scratch = tern_server_provider::instructions::build_scratch_instructions(policy);
    (!scratch.is_empty()).then(|| {
        serde_json::Map::from_iter([(
            "tern_scratch".into(),
            json!({ "kind": "application", "value": scratch }),
        )])
    })
}

fn turn_context(native: &str, input: &Value) -> Result<TurnContext, AdapterError> {
    let provider = &input["providerThread"];
    Ok(TurnContext {
        native_thread_id: native.to_owned(),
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
        access: Access::of(&input["runtimePolicy"]),
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use tern_server_provider::instructions::SCRATCH_WORKSPACE_INSTRUCTIONS;

    use super::additional_context;

    #[test]
    fn a_turn_says_what_the_folder_is_only_without_a_project() {
        let told = additional_context(&json!({ "cwd": "/scratch/a", "scratch": true })).unwrap();
        assert_eq!(
            told["tern_scratch"],
            json!({ "kind": "application", "value": SCRATCH_WORKSPACE_INSTRUCTIONS })
        );
        assert_eq!(additional_context(&json!({ "cwd": "/work/app" })), None);
    }
}
