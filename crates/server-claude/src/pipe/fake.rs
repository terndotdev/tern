//! A scripted [`ClaudeSdk`] for tests: it records what the adapter asks, answers controls from a
//! table, and lets the test speak for the SDK (messages, ends, callbacks).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use serde_json::Value;
use tokio::sync::{Notify, mpsc};

use super::{
    CallbackError, ClaudeSdk, Control, HistoryCall, HistoryTarget, Probe, Query, QueryCallbacks,
    QueryControl, QueryEnd, QueryEvent, QueryStart, SdkAnswer, SdkError,
};

/// What the adapter did to one query.
#[derive(Debug, Clone, PartialEq)]
pub enum Sent {
    Input(Value),
    Control(Control),
    Close { kill: bool },
}

struct FakeQueryState {
    start: QueryStart,
    callbacks: Arc<dyn QueryCallbacks>,
    events: Option<mpsc::UnboundedSender<QueryEvent>>,
    sent: Vec<Sent>,
}

#[derive(Default)]
struct State {
    queries: Vec<(String, FakeQueryState)>,
    /// Answers to controls by operation; a control without one answers `null`.
    controls: HashMap<&'static str, Result<Value, SdkError>>,
    /// The next starts' failures, first first.
    start_failures: Vec<SdkError>,
    history: Vec<(HistoryCall, HistoryTarget)>,
    history_answers: Vec<Result<Value, SdkError>>,
    /// Prompts are taken but not answered yet, as when Node is slow to answer the send while
    /// Claude already replies.
    inputs_held: bool,
    /// How probes are answered; without it a probe fails.
    probe: Option<ProbeScript>,
    probes: Vec<Probe>,
    /// Probes start but do not answer yet.
    probes_held: bool,
}

/// What a scripted probe answers.
pub type ProbeScript = Arc<dyn Fn(&Probe) -> Result<Value, SdkError> + Send + Sync>;

/// The scripted SDK. Clones share it.
#[derive(Clone, Default)]
pub struct FakeSdk {
    state: Arc<Mutex<State>>,
    changed: Arc<Notify>,
}

impl FakeSdk {
    pub fn new() -> Self {
        Self::default()
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().expect("the fake SDK is not poisoned")
    }

    /// Answers every `operation` control with `answer` from now on.
    pub fn answer_control(&self, operation: &'static str, answer: Result<Value, SdkError>) {
        self.state().controls.insert(operation, answer);
    }

    /// Fails the next start with `error`.
    pub fn fail_next_start(&self, error: SdkError) {
        self.state().start_failures.push(error);
    }

    /// Answers the next history call with `answer`.
    pub fn answer_history(&self, answer: Result<Value, SdkError>) {
        self.state().history_answers.push(answer);
    }

    /// Takes prompts from now on without answering them until [`Self::answer_inputs`].
    pub fn hold_inputs(&self) {
        self.state().inputs_held = true;
    }

    /// Answers the prompts held so far and every later one at once.
    pub fn answer_inputs(&self) {
        self.state().inputs_held = false;
        self.changed.notify_waiters();
    }

    /// Answers every probe from now on with what `script` returns for it.
    pub fn answer_probes(
        &self,
        script: impl Fn(&Probe) -> Result<Value, SdkError> + Send + Sync + 'static,
    ) {
        self.state().probe = Some(Arc::new(script));
    }

    /// Starts probes from now on without answering them until [`Self::release_probes`].
    pub fn hold_probes(&self) {
        self.state().probes_held = true;
    }

    /// Answers the probes held so far and every later one at once.
    pub fn release_probes(&self) {
        self.state().probes_held = false;
        self.changed.notify_waiters();
    }

    /// Waits until `count` probes were asked.
    pub async fn wait_probes(&self, count: usize) {
        loop {
            let changed = self.changed.notified();
            if self.state().probes.len() >= count {
                return;
            }
            changed.await;
        }
    }

    /// The probes asked so far.
    pub fn probes(&self) -> Vec<Probe> {
        self.state().probes.clone()
    }

    /// The history calls made so far.
    pub fn history_calls(&self) -> Vec<(HistoryCall, HistoryTarget)> {
        self.state().history.clone()
    }

    /// How many queries were started.
    pub fn started(&self) -> usize {
        self.state().queries.len()
    }

    /// Waits until `count` queries were started.
    pub async fn wait_started(&self, count: usize) {
        loop {
            let changed = self.changed.notified();
            if self.started() >= count {
                return;
            }
            changed.await;
        }
    }

    /// The `index`th query started, from 0.
    pub fn query(&self, index: usize) -> FakeQuery {
        let id = self.state().queries[index].0.clone();
        FakeQuery {
            sdk: self.clone(),
            id,
        }
    }
}

/// One query of a [`FakeSdk`], as the test sees it.
pub struct FakeQuery {
    sdk: FakeSdk,
    id: String,
}

impl FakeQuery {
    fn with<T>(&self, read: impl FnOnce(&mut FakeQueryState) -> T) -> T {
        let mut state = self.sdk.state();
        #[expect(
            clippy::expect_used,
            reason = "FakeQuery is constructed from an existing id and FakeSdk never removes recorded queries"
        )]
        let (_, query) = state
            .queries
            .iter_mut()
            .find(|(id, _)| *id == self.id)
            .expect("the query was started");
        read(query)
    }

    /// What it started with.
    pub fn start(&self) -> QueryStart {
        self.with(|query| query.start.clone())
    }

    /// What the adapter sent it, in order.
    pub fn sent(&self) -> Vec<Sent> {
        self.with(|query| query.sent.clone())
    }

    /// Waits until the adapter sent it `count` things.
    pub async fn wait_sent(&self, count: usize) -> Vec<Sent> {
        loop {
            let changed = self.sdk.changed.notified();
            let sent = self.sent();
            if sent.len() >= count {
                return sent;
            }
            changed.await;
        }
    }

    /// The SDK reports `message`.
    pub fn emit(&self, message: Value) {
        self.with(|query| {
            if let Some(events) = &query.events {
                let _ = events.send(QueryEvent::Message(message));
            }
        });
    }

    /// The query ends.
    pub fn end(&self, end: QueryEnd) {
        self.with(|query| {
            if let Some(events) = query.events.take() {
                let _ = events.send(QueryEvent::Ended(end));
            }
        });
    }

    /// Its callbacks, to ask what the SDK would.
    pub fn callbacks(&self) -> Arc<dyn QueryCallbacks> {
        self.with(|query| query.callbacks.clone())
    }
}

struct FakeControl {
    sdk: FakeSdk,
    id: String,
}

impl FakeControl {
    fn record(&self, sent: Sent) -> Result<(), SdkError> {
        let recorded = {
            let mut state = self.sdk.state();
            match state.queries.iter_mut().find(|(id, _)| *id == self.id) {
                Some((_, query))
                    if query.events.is_some() || matches!(sent, Sent::Close { .. }) =>
                {
                    if matches!(sent, Sent::Close { .. })
                        && let Some(events) = query.events.take()
                    {
                        let _ = events.send(QueryEvent::Ended(QueryEnd::default()));
                    }
                    query.sent.push(sent);
                    Ok(())
                }
                _ => Err(SdkError::NotRunning),
            }
        };
        self.sdk.changed.notify_waiters();
        recorded
    }
}

impl QueryControl for FakeControl {
    fn input(&self, message: Value) -> SdkAnswer<()> {
        let recorded = self.record(Sent::Input(message));
        let sdk = self.sdk.clone();
        Box::pin(async move {
            loop {
                let changed = sdk.changed.notified();
                if !sdk.state().inputs_held {
                    return recorded;
                }
                changed.await;
            }
        })
    }

    fn control(&self, control: Control) -> SdkAnswer {
        let (operation, _) = control.encode();
        let recorded = self.record(Sent::Control(control));
        let answer = self
            .sdk
            .state()
            .controls
            .get(operation)
            .cloned()
            .unwrap_or(Ok(Value::Null));
        Box::pin(async move { recorded.and(answer) })
    }

    fn close(&self, kill: bool) -> SdkAnswer<()> {
        let recorded = self.record(Sent::Close { kill });
        Box::pin(async move { recorded.or(Ok(())) })
    }
}

impl ClaudeSdk for FakeSdk {
    fn start(&self, start: QueryStart, callbacks: Arc<dyn QueryCallbacks>) -> SdkAnswer<Query> {
        let started = {
            let mut state = self.state();
            if state.start_failures.is_empty() {
                let id = format!("q{}", state.queries.len() + 1);
                let (events, receiver) = mpsc::unbounded_channel();
                state.queries.push((
                    id.clone(),
                    FakeQueryState {
                        start,
                        callbacks,
                        events: Some(events),
                        sent: Vec::new(),
                    },
                ));
                Ok(Query {
                    control: Arc::new(FakeControl {
                        sdk: self.clone(),
                        id: id.clone(),
                    }),
                    id,
                    events: receiver,
                })
            } else {
                Err(state.start_failures.remove(0))
            }
        };
        self.changed.notify_waiters();
        Box::pin(async move { started })
    }

    fn probe(&self, probe: Probe) -> SdkAnswer {
        let script = self.state().probe.clone();
        let answer = script.map_or_else(
            || {
                Err(SdkError::Failed {
                    method: super::method::PROBE,
                    message: "the fake SDK does not probe".into(),
                })
            },
            |script| script(&probe),
        );
        self.state().probes.push(probe);
        self.changed.notify_waiters();
        let sdk = self.clone();
        Box::pin(async move {
            loop {
                let changed = sdk.changed.notified();
                if !sdk.state().probes_held {
                    return answer;
                }
                changed.await;
            }
        })
    }

    fn settings(&self, _: Option<String>, _: Vec<String>) -> SdkAnswer {
        Box::pin(async { Ok(serde_json::json!({ "effective": {}, "sources": [] })) })
    }

    fn history(&self, call: HistoryCall, target: HistoryTarget) -> SdkAnswer {
        let answer = {
            let mut state = self.state();
            state.history.push((call, target));
            if state.history_answers.is_empty() {
                Ok(Value::Array(Vec::new()))
            } else {
                state.history_answers.remove(0)
            }
        };
        Box::pin(async move { answer })
    }
}

/// Callbacks that refuse everything, for tests that do not reach them.
pub struct NoCallbacks;

impl QueryCallbacks for NoCallbacks {
    fn spawned(&self, _: u32) -> super::CallbackAnswer<()> {
        Box::pin(async { Ok(()) })
    }
    fn can_use_tool(&self, _: Value) -> super::CallbackAnswer {
        Box::pin(async { Err(CallbackError("not expected".into())) })
    }
    fn elicitation(&self, _: Value) -> super::CallbackAnswer {
        Box::pin(async { Err(CallbackError("not expected".into())) })
    }
    fn user_dialog(&self, _: Value) -> super::CallbackAnswer {
        Box::pin(async { Err(CallbackError("not expected".into())) })
    }
    fn hook(&self, _: Value) -> super::CallbackAnswer {
        Box::pin(async { Err(CallbackError("not expected".into())) })
    }
}
