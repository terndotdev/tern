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

/// What a query that hangs still reacts to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hang {
    /// Its CLI answers no control and does not close when asked to, until it is killed.
    UntilKilled,
    /// Not even a kill ends it, as when Node hangs too.
    Forever,
}

struct FakeQueryState {
    start: QueryStart,
    callbacks: Arc<dyn QueryCallbacks>,
    events: Option<mpsc::UnboundedSender<QueryEvent>>,
    sent: Vec<Sent>,
    hang: Option<Hang>,
}

#[derive(Default)]
struct State {
    queries: Vec<(String, FakeQueryState)>,
    /// Answers to controls by operation; a control without one answers `null`.
    controls: HashMap<&'static str, Result<Value, SdkError>>,
    /// The next starts' failures, first first.
    start_failures: Vec<SdkError>,
    /// How the next query ends as it starts.
    ends_at_start: Option<QueryEnd>,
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

    fn state(&self) -> Result<std::sync::MutexGuard<'_, State>, SdkError> {
        self.state
            .lock()
            .map_err(|_| SdkError::Unavailable("the fake SDK state is poisoned".into()))
    }

    /// Answers every `operation` control with `answer` from now on.
    pub fn answer_control(
        &self,
        operation: &'static str,
        answer: Result<Value, SdkError>,
    ) -> Result<(), SdkError> {
        self.state()?.controls.insert(operation, answer);
        Ok(())
    }

    /// Fails the next start with `error`.
    pub fn fail_next_start(&self, error: SdkError) -> Result<(), SdkError> {
        self.state()?.start_failures.push(error);
        Ok(())
    }

    /// Ends the next query with `end` as it starts, as when Claude Code exits while it boots.
    pub fn end_next_query(&self, end: QueryEnd) -> Result<(), SdkError> {
        self.state()?.ends_at_start = Some(end);
        Ok(())
    }

    /// Answers the next history call with `answer`.
    pub fn answer_history(&self, answer: Result<Value, SdkError>) -> Result<(), SdkError> {
        self.state()?.history_answers.push(answer);
        Ok(())
    }

    /// Takes prompts from now on without answering them until [`Self::answer_inputs`].
    pub fn hold_inputs(&self) -> Result<(), SdkError> {
        self.state()?.inputs_held = true;
        Ok(())
    }

    /// Answers the prompts held so far and every later one at once.
    pub fn answer_inputs(&self) -> Result<(), SdkError> {
        self.state()?.inputs_held = false;
        self.changed.notify_waiters();
        Ok(())
    }

    /// Answers every probe from now on with what `script` returns for it.
    pub fn answer_probes(
        &self,
        script: impl Fn(&Probe) -> Result<Value, SdkError> + Send + Sync + 'static,
    ) -> Result<(), SdkError> {
        self.state()?.probe = Some(Arc::new(script));
        Ok(())
    }

    /// Starts probes from now on without answering them until [`Self::release_probes`].
    pub fn hold_probes(&self) -> Result<(), SdkError> {
        self.state()?.probes_held = true;
        Ok(())
    }

    /// Answers the probes held so far and every later one at once.
    pub fn release_probes(&self) -> Result<(), SdkError> {
        self.state()?.probes_held = false;
        self.changed.notify_waiters();
        Ok(())
    }

    /// Waits until `count` probes were asked.
    pub async fn wait_probes(&self, count: usize) -> Result<(), SdkError> {
        loop {
            let changed = self.changed.notified();
            if self.state()?.probes.len() >= count {
                return Ok(());
            }
            changed.await;
        }
    }

    /// The probes asked so far.
    pub fn probes(&self) -> Result<Vec<Probe>, SdkError> {
        Ok(self.state()?.probes.clone())
    }

    /// The history calls made so far.
    pub fn history_calls(&self) -> Result<Vec<(HistoryCall, HistoryTarget)>, SdkError> {
        Ok(self.state()?.history.clone())
    }

    /// How many queries were started.
    pub fn started(&self) -> Result<usize, SdkError> {
        Ok(self.state()?.queries.len())
    }

    /// Waits until `count` queries were started.
    pub async fn wait_started(&self, count: usize) -> Result<(), SdkError> {
        loop {
            let changed = self.changed.notified();
            if self.started()? >= count {
                return Ok(());
            }
            changed.await;
        }
    }

    /// The `index`th query started, from 0.
    pub fn query(&self, index: usize) -> Result<FakeQuery, SdkError> {
        let id = self
            .state()?
            .queries
            .get(index)
            .ok_or(SdkError::NotRunning)?
            .0
            .clone();
        Ok(FakeQuery {
            sdk: self.clone(),
            id,
        })
    }
}

/// One query of a [`FakeSdk`], as the test sees it.
pub struct FakeQuery {
    sdk: FakeSdk,
    id: String,
}

impl FakeQuery {
    fn with<T>(&self, read: impl FnOnce(&mut FakeQueryState) -> T) -> Result<T, SdkError> {
        let mut state = self.sdk.state()?;
        let (_, query) = state
            .queries
            .iter_mut()
            .find(|(id, _)| *id == self.id)
            .ok_or(SdkError::NotRunning)?;
        Ok(read(query))
    }

    /// What it started with.
    pub fn start(&self) -> Result<QueryStart, SdkError> {
        self.with(|query| query.start.clone())
    }

    /// What the adapter sent it, in order.
    pub fn sent(&self) -> Result<Vec<Sent>, SdkError> {
        self.with(|query| query.sent.clone())
    }

    /// Waits until the adapter sent it `count` things.
    pub async fn wait_sent(&self, count: usize) -> Result<Vec<Sent>, SdkError> {
        loop {
            let changed = self.sdk.changed.notified();
            let sent = self.sent()?;
            if sent.len() >= count {
                return Ok(sent);
            }
            changed.await;
        }
    }

    /// The SDK reports `message`.
    pub fn emit(&self, message: Value) -> Result<(), SdkError> {
        self.with(|query| {
            if let Some(events) = &query.events {
                let _ = events.send(QueryEvent::Message(message));
            }
        })
    }

    /// The query ends.
    pub fn end(&self, end: QueryEnd) -> Result<(), SdkError> {
        self.with(|query| {
            if let Some(events) = query.events.take() {
                let _ = events.send(QueryEvent::Ended(end));
            }
        })
    }

    /// The query hangs from now on.
    pub fn hang(&self, hang: Hang) -> Result<(), SdkError> {
        self.with(|query| query.hang = Some(hang))
    }

    /// Its callbacks, to ask what the SDK would.
    pub fn callbacks(&self) -> Result<Arc<dyn QueryCallbacks>, SdkError> {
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
            let mut state = self.sdk.state()?;
            match state.queries.iter_mut().find(|(id, _)| *id == self.id) {
                Some((_, query))
                    if query.events.is_some() || matches!(sent, Sent::Close { .. }) =>
                {
                    let ends = match (&sent, query.hang) {
                        (Sent::Close { .. }, None) => true,
                        (Sent::Close { kill }, Some(Hang::UntilKilled)) => *kill,
                        _ => false,
                    };
                    if ends && let Some(events) = query.events.take() {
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

    fn hang(&self) -> Option<Hang> {
        let state = self.sdk.state().ok()?;
        let (_, query) = state.queries.iter().find(|(id, _)| *id == self.id)?;
        query.hang
    }
}

impl QueryControl for FakeControl {
    fn input(&self, message: Value) -> SdkAnswer<()> {
        let recorded = self.record(Sent::Input(message));
        let sdk = self.sdk.clone();
        Box::pin(async move {
            recorded?;
            loop {
                let changed = sdk.changed.notified();
                if !sdk.state()?.inputs_held {
                    return Ok(());
                }
                changed.await;
            }
        })
    }

    fn control(&self, control: Control) -> SdkAnswer {
        let (operation, _) = control.encode();
        let recorded = self.record(Sent::Control(control));
        let answer = recorded.and_then(|()| {
            self.sdk
                .state()?
                .controls
                .get(operation)
                .cloned()
                .unwrap_or(Ok(Value::Null))
        });
        let hangs = self.hang().is_some();
        Box::pin(async move {
            if hangs {
                return std::future::pending().await;
            }
            // Node answers later, once what the query reported before is read.
            tokio::task::yield_now().await;
            answer
        })
    }

    fn close(&self, kill: bool) -> SdkAnswer<()> {
        let recorded = self.record(Sent::Close { kill });
        let hangs = self.hang() == Some(Hang::Forever);
        Box::pin(async move {
            if hangs {
                return std::future::pending().await;
            }
            match recorded {
                Err(SdkError::NotRunning) => Ok(()),
                outcome => outcome,
            }
        })
    }
}

impl ClaudeSdk for FakeSdk {
    fn start(&self, start: QueryStart, callbacks: Arc<dyn QueryCallbacks>) -> SdkAnswer<Query> {
        let started = self.state().and_then(|mut state| {
            if state.start_failures.is_empty() {
                let id = format!("q{}", state.queries.len() + 1);
                let (events, receiver) = mpsc::unbounded_channel();
                let events = match state.ends_at_start.take() {
                    Some(end) => {
                        let _ = events.send(QueryEvent::Ended(end));
                        None
                    }
                    None => Some(events),
                };
                state.queries.push((
                    id.clone(),
                    FakeQueryState {
                        start,
                        callbacks,
                        events,
                        sent: Vec::new(),
                        hang: None,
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
        });
        self.changed.notify_waiters();
        Box::pin(async move { started })
    }

    fn probe(&self, probe: Probe) -> SdkAnswer {
        let script = match self.state() {
            Ok(state) => state.probe.clone(),
            Err(error) => return Box::pin(async move { Err(error) }),
        };
        let answer = script.map_or_else(
            || {
                Err(SdkError::Failed {
                    method: super::method::PROBE,
                    message: "the fake SDK does not probe".into(),
                })
            },
            |script| script(&probe),
        );
        match self.state() {
            Ok(mut state) => state.probes.push(probe),
            Err(error) => return Box::pin(async move { Err(error) }),
        }
        self.changed.notify_waiters();
        let sdk = self.clone();
        Box::pin(async move {
            loop {
                let changed = sdk.changed.notified();
                if !sdk.state()?.probes_held {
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
        let answer = self.state().and_then(|mut state| {
            state.history.push((call, target));
            if state.history_answers.is_empty() {
                Ok(Value::Array(Vec::new()))
            } else {
                state.history_answers.remove(0)
            }
        });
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

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn poisoned_fixture_state_returns_errors_to_the_adapter_and_test() {
        let sdk = FakeSdk::new();
        let state = &sdk.state;
        assert!(
            std::panic::catch_unwind(|| {
                let _guard = state.lock().unwrap();
                panic!("poison the fixture state");
            })
            .is_err()
        );
        assert!(matches!(sdk.query(0), Err(SdkError::Unavailable(_))));
        assert!(matches!(
            sdk.start(QueryStart::default(), Arc::new(NoCallbacks)).await,
            Err(SdkError::Unavailable(message)) if message.contains("poisoned")
        ));
    }
}
