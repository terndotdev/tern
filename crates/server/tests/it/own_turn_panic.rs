//! What a panic leaves while a thread's agent is handed something. A panic used to leave the
//! thread at `starting` or `running` for good, with no error, and no later message arrived until
//! the server restarted, and some not even then. The adapter here panics once, where a test says
//! so, holding a lock of its session as it does: a session that panicked can take nothing more.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use serde_json::{Value, json};
use tern_server::own::Own;
use tern_server_provider::Registry;
use tern_server_provider::adapter::{Answer, Opened, Operation, ProviderAdapter, SessionRuntime};
use tern_server_provider::error::AdapterError;
use tern_server_provider::event::SessionEvent;
use tokio::sync::mpsc;

use crate::common::fake_provider::{self, FakeProvider, Turn};
use crate::common::{Socket, TestResult, call, open, replay, scratch_tools, start_own_with};

const DISPATCH: &str = "orchestration.dispatchCommand";
const THREAD: &str = "panics";
const TIMEOUT: Duration = Duration::from_secs(20);
/// What the adapter panics with, which only the server's log may say.
const PANIC: &str = "synthetic panic";

#[derive(Clone, Copy, PartialEq)]
enum At {
    Capabilities,
    Open,
    Operation(Operation),
}

/// Where the adapter panics next, if anywhere.
#[derive(Clone, Default)]
struct Armed(Arc<Mutex<Option<At>>>);

impl Armed {
    fn point(&self) -> MutexGuard<'_, Option<At>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn set(&self, at: At) {
        *self.point() = Some(at);
    }

    /// Panics if `at` is where the test asked for it, once.
    fn reach(&self, at: At) {
        let here = self.point().take_if(|armed| *armed == at).is_some();
        assert!(!here, "{PANIC}");
    }
}

struct Panicking {
    inner: FakeProvider,
    armed: Armed,
    capabilities: Value,
}

impl ProviderAdapter for Panicking {
    fn name(&self) -> &'static str {
        self.inner.name()
    }

    fn capabilities(&self, _: &str) -> Answer {
        let (armed, capabilities) = (self.armed.clone(), self.capabilities.clone());
        Box::pin(async move {
            armed.reach(At::Capabilities);
            Ok(capabilities)
        })
    }

    fn plan_selection_transition(&self, id: &str, input: Value) -> Answer {
        self.inner.plan_selection_transition(id, input)
    }

    fn open_session(&self, id: &str, input: Value) -> Answer<Arc<dyn SessionRuntime>> {
        let open = self.inner.open_session(id, input);
        let (armed, capabilities) = (self.armed.clone(), self.capabilities.clone());
        Box::pin(async move {
            armed.reach(At::Open);
            let inner = open.await?;
            let mut opened = inner.opened().clone();
            opened
                .provider_session
                .insert("capabilities".into(), capabilities);
            Ok(Arc::new(Session {
                inner,
                opened,
                armed,
                state: Mutex::default(),
            }) as Arc<dyn SessionRuntime>)
        })
    }
}

struct Session {
    inner: Arc<dyn SessionRuntime>,
    opened: Opened,
    armed: Armed,
    state: Mutex<()>,
}

impl SessionRuntime for Session {
    fn adapter(&self) -> &'static str {
        self.inner.adapter()
    }

    fn id(&self) -> &str {
        self.inner.id()
    }

    fn opened(&self) -> &Opened {
        &self.opened
    }

    fn supports(&self, operation: Operation) -> bool {
        operation == Operation::SteerTurn || self.inner.supports(operation)
    }

    fn run(&self, operation: Operation, input: Value) -> Answer {
        let Ok(_state) = self.state.lock() else {
            return Box::pin(async { Err(AdapterError::Closed) });
        };
        self.armed.reach(At::Operation(operation));
        self.inner.run(operation, input)
    }

    fn context_window(&self, input: Value) -> Answer {
        self.inner.context_window(input)
    }

    fn close(&self) -> Answer<()> {
        self.inner.close()
    }
}

struct Fixture {
    _dir: tempfile::TempDir,
    own: Arc<Own>,
    socket: Socket,
    turns: mpsc::UnboundedReceiver<Turn>,
    events: mpsc::Sender<SessionEvent>,
    armed: Armed,
    sent: usize,
}

impl Fixture {
    /// A thread whose agent takes a steer into its turn, or restarts the turn for it.
    async fn new(steers: bool) -> TestResult<Self> {
        let dir = tempfile::tempdir()?;
        let (workspace, home) = (dir.path().join("workspace"), dir.path().join("home"));
        std::fs::create_dir(&workspace)?;
        std::fs::create_dir(&home)?;
        let (own, address) = start_own_with(&dir.path().join("own"), scratch_tools(&home)).await?;
        let (events, received) = mpsc::channel(64);
        let (control, turns) = mpsc::unbounded_channel();
        let armed = Armed::default();
        let adapter = Panicking {
            inner: FakeProvider::new(events.clone(), true, false, Some(control)),
            armed: armed.clone(),
            capabilities: json!({
                "turns": {
                    "supportsInterrupt": true, "supportsActiveSteering": steers,
                    "supportsSteeringByInterruptRestart": true, "supportsQueuedMessages": true,
                },
                "threads": {"canRollbackThread": true},
                "checkpointing": {
                    "providerCanRollbackConversation": true, "providerRollbackReturnsSnapshot": true,
                },
            }),
        };
        own.turns.attach(
            Arc::new(Registry::new().route("codex", Arc::new(adapter))),
            received,
        );
        let socket = open(&address).await?;
        let mut fixture = Self {
            _dir: dir,
            own,
            socket,
            turns,
            events,
            armed,
            sent: 0,
        };
        let project = json!({
            "type": "project.create", "commandId": "create-project", "projectId": "p-main",
            "title": "Panics", "workspaceRoot": workspace,
        });
        fixture.accepted("projects.mutate", &project).await?;
        let mut thread = replay::create_thread(THREAD, "default");
        thread["modelSelection"] = fake_provider::selection();
        fixture.accepted(DISPATCH, &thread).await?;
        Ok(fixture)
    }

    async fn accepted(&mut self, method: &str, input: &Value) -> TestResult {
        let answer = call(&mut self.socket, 1, method, input).await?;
        assert_eq!(answer["_tag"], "Success", "{input}: {answer}");
        Ok(())
    }

    /// Sends the thread its next message, as `queued` behind the turn under way or right away.
    async fn say(&mut self, queued: bool) -> TestResult {
        let mut message = replay::message(THREAD, self.sent);
        if queued {
            message["dispatchMode"] = json!({"type": "queue_after_active"});
            message
                .as_object_mut()
                .ok_or("the message fixture must be an object")?
                .remove("deliveryIntent");
        }
        self.sent += 1;
        self.accepted(DISPATCH, &message).await
    }

    fn panic_at(&self, operation: Operation) {
        self.armed.set(At::Operation(operation));
    }

    /// The next turn that reaches the agent, once it runs.
    async fn turn(&mut self, ordinal: i64) -> TestResult<Turn> {
        let turn = tokio::time::timeout(TIMEOUT, self.turns.recv())
            .await
            .map_err(|_| {
                format!(
                    "run {ordinal} never reached the agent: {:?}",
                    self.run(ordinal)
                )
            })?
            .ok_or("the fake provider is gone")?;
        assert_eq!(turn.input["runOrdinal"], ordinal);
        // The turn itself, which a Stop or a steer goes to, is stored after its run.
        self.until("the turn runs", |own| {
            own.db.read(|tx| {
                tx.query_row(
                    "SELECT EXISTS (SELECT 1 FROM orchestration_v2_projection_provider_turns \
                     WHERE thread_id = ?1 AND run_attempt_id = ?2 AND status = 'running')",
                    [THREAD, turn.input["attemptId"].as_str().unwrap_or_default()],
                    |row| row.get(0),
                )
            })
        })
        .await?;
        Ok(turn)
    }

    async fn until(&self, what: &str, met: impl Fn(&Own) -> rusqlite::Result<bool>) -> TestResult {
        tokio::time::timeout(TIMEOUT, async {
            while !met(&self.own)? {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            TestResult::Ok(())
        })
        .await
        .map_err(|_| format!("timed out waiting until {what}"))?
    }

    fn payloads(&self, sql: &str) -> rusqlite::Result<Vec<Value>> {
        self.own.db.read(|tx| {
            tx.prepare(sql)?
                .query_map([THREAD], |row| row.get::<_, String>(0))?
                .map(|row| Ok(serde_json::from_str(&row?).unwrap_or_default()))
                .collect()
        })
    }

    fn run(&self, ordinal: i64) -> TestResult<Value> {
        let runs = self.payloads(
            "SELECT payload_json FROM orchestration_v2_projection_runs WHERE thread_id = ?1",
        )?;
        let run = runs.iter().find(|run| run["ordinal"] == ordinal);
        Ok(run
            .cloned()
            .ok_or_else(|| format!("the thread has no run {ordinal}: {runs:?}"))?)
    }

    /// Waits until the run ended, which the thread shows as a failure that says `while_`.
    async fn failed(&self, ordinal: i64, while_: &str) -> TestResult {
        self.until("the run failed", |own| {
            own.db.read(|tx| {
                tx.query_row(
                    "SELECT EXISTS (SELECT 1 FROM orchestration_v2_projection_runs \
                     WHERE thread_id = ?1 AND ordinal = ?2 AND status = 'failed')",
                    rusqlite::params![THREAD, ordinal],
                    |row| row.get(0),
                )
            })
        })
        .await?;
        let run = self.run(ordinal)?;
        says(&run["failure"]["message"], while_);
        let errors = self.payloads(
            "SELECT payload_json FROM orchestration_v2_projection_turn_items \
             WHERE thread_id = ?1 AND type = 'error'",
        )?;
        let shown = errors
            .iter()
            .find(|item| item["failure"]["message"] == run["failure"]["message"]);
        assert!(
            shown.is_some_and(|item| item["runId"] == run["id"]),
            "{errors:?}"
        );
        Ok(())
    }

    /// The thread's next turn reaches the agent and completes, with no effect left behind.
    async fn goes_on(&mut self, ordinal: i64) -> TestResult {
        self.turn(ordinal).await?.finish("completed").await?;
        self.until("the run completed", |own| {
            own.db.read(|tx| {
                tx.query_row(
                    "SELECT EXISTS (SELECT 1 FROM orchestration_v2_projection_runs \
                     WHERE thread_id = ?1 AND ordinal = ?2 AND status = 'completed')",
                    rusqlite::params![THREAD, ordinal],
                    |row| row.get(0),
                )
            })
        })
        .await?;
        self.effects_settled(0).await
    }

    /// Waits until no effect is under way; `failed` of them failed, in plain words.
    async fn effects_settled(&self, failed: usize) -> TestResult {
        tokio::time::timeout(TIMEOUT, replay::effects_done(self.own.db.path(), THREAD)).await?;
        let errors: Vec<String> = self.own.db.read(|tx| {
            tx.prepare(
                "SELECT last_error FROM orchestration_v2_effect_outbox \
                 WHERE thread_id = ?1 AND status = 'failed'",
            )?
            .query_map([THREAD], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()
        })?;
        assert!(errors.len() >= failed, "{errors:?}");
        for error in errors {
            says(&json!(error), "");
        }
        Ok(())
    }
}

/// Plain words of the server's, not the panic's.
fn says(message: &Value, while_: &str) {
    let message = message.as_str().unwrap_or_default();
    assert!(message.contains("internal error"), "{message}");
    assert!(message.contains(while_), "{message}");
    assert!(!message.contains(PANIC), "{message}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_panic_as_a_session_opens_fails_the_run_and_the_next_message_opens_one() -> TestResult {
    let mut thread = Fixture::new(true).await?;
    thread.armed.set(At::Open);
    thread.say(false).await?;
    thread.failed(1, "started this turn").await?;
    thread.effects_settled(1).await?;
    thread.say(false).await?;
    thread.goes_on(2).await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_panic_as_a_conversation_loads_fails_the_run_and_the_next_one_loads_it() -> TestResult {
    let mut thread = Fixture::new(true).await?;
    thread.panic_at(Operation::EnsureThread);
    thread.say(false).await?;
    thread.failed(1, "started this turn").await?;
    thread.effects_settled(1).await?;
    thread.say(false).await?;
    thread.goes_on(2).await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_panic_as_a_turn_starts_fails_the_run_and_the_queued_message_goes_out() -> TestResult {
    let mut thread = Fixture::new(true).await?;
    thread.say(false).await?;
    let first = thread.turn(1).await?;
    thread.say(true).await?;
    thread.say(true).await?;
    thread.panic_at(Operation::StartTurn);
    first.finish("completed").await?;
    thread.failed(2, "started this turn").await?;
    thread.goes_on(3).await?;
    thread.effects_settled(1).await
}

/// The adapter is asked what its turn takes before a steer is stored. The client waited for its
/// answer for good.
#[tokio::test(flavor = "multi_thread")]
async fn a_panic_before_a_message_is_stored_answers_that_it_failed() -> TestResult {
    let mut thread = Fixture::new(true).await?;
    thread.say(false).await?;
    let first = thread.turn(1).await?;
    thread.armed.set(At::Capabilities);
    let answer = call(
        &mut thread.socket,
        1,
        DISPATCH,
        &replay::message(THREAD, 10),
    )
    .await?;
    assert_eq!(answer["_tag"], "Failure", "{answer}");
    says(&json!(answer.to_string()), "");
    first.finish("completed").await?;
    thread.say(false).await?;
    thread.goes_on(2).await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_panic_over_a_steer_ends_the_turn_and_the_queued_message_goes_out() -> TestResult {
    let mut thread = Fixture::new(true).await?;
    thread.say(false).await?;
    let _steered = thread.turn(1).await?;
    thread.say(true).await?;
    thread.panic_at(Operation::SteerTurn);
    let mut steer = replay::message(THREAD, 10);
    steer["deliveryIntent"] = json!("steer");
    thread.accepted(DISPATCH, &steer).await?;
    thread.failed(1, "handed your message to the agent").await?;
    thread.goes_on(2).await?;
    thread.effects_settled(1).await
}

/// A provider that takes no steer into its turn restarts the turn for it: the run is `starting`
/// from the command on, though its turn was never stopped.
#[tokio::test(flavor = "multi_thread")]
async fn a_panic_as_a_steer_restarts_the_turn_fails_the_run() -> TestResult {
    let mut thread = Fixture::new(false).await?;
    thread.say(false).await?;
    let _steered = thread.turn(1).await?;
    thread.panic_at(Operation::InterruptTurn);
    let mut steer = replay::message(THREAD, 10);
    steer["deliveryIntent"] = json!("steer");
    thread.accepted(DISPATCH, &steer).await?;
    thread.failed(1, "started this turn").await?;
    thread.effects_settled(1).await?;
    thread.say(false).await?;
    thread.goes_on(2).await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_panic_as_a_turn_is_stopped_ends_it_and_the_next_message_goes_through() -> TestResult {
    let mut thread = Fixture::new(true).await?;
    thread.say(false).await?;
    let _stopped = thread.turn(1).await?;
    thread.say(true).await?;
    thread.panic_at(Operation::InterruptTurn);
    let stop = json!({"type": "thread.stop", "commandId": "stop", "threadId": THREAD});
    thread.accepted(DISPATCH, &stop).await?;
    thread.failed(1, "stopped this turn").await?;
    thread.effects_settled(1).await?;
    // Stop holds what was queued, a panic or not, until the user sends again.
    let held = thread.run(2)?;
    assert_eq!(
        (&held["status"], &held["queueHeld"]),
        (&json!("queued"), &json!(true))
    );
    // The new message goes ahead of the held one, which moves behind it.
    thread.say(false).await?;
    thread.goes_on(3).await?;
    thread.goes_on(4).await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_panic_over_an_answer_ends_the_turn_and_the_queued_message_goes_out() -> TestResult {
    let mut thread = Fixture::new(true).await?;
    thread.say(false).await?;
    let asking = thread.turn(1).await?;
    let (run, root) = (&asking.input["runId"], &asking.input["rootNodeId"]);
    let provider_thread = &asking.input["providerThread"];
    let session = provider_thread["providerSessionId"]
        .as_str()
        .ok_or("the turn has no session")?;
    for event in [
        json!({"type": "node.updated", "driver": "codex", "node": {
            "id": "node-approval", "threadId": THREAD, "runId": run, "parentNodeId": root,
            "rootNodeId": root, "kind": "approval_request", "status": "waiting",
            "countsForRun": false, "providerThreadId": provider_thread["id"],
            "providerTurnId": null, "nativeItemRef": null, "runtimeRequestId": "approval",
            "checkpointScopeId": null, "startedAt": null, "completedAt": null,
        }}),
        json!({"type": "runtime_request.updated", "driver": "codex", "threadId": THREAD,
            "runtimeRequest": {
                "id": "approval", "nodeId": "node-approval", "providerTurnId": null,
                "nativeRequestRef": null, "kind": "command", "status": "pending",
                "responseCapability": {"type": "live", "providerSessionId": session},
                "createdAt": "2026-12-10T00:00:00.000Z", "resolvedAt": null,
        }}),
    ] {
        let session_id = session.to_owned();
        thread
            .events
            .send(SessionEvent::Event { session_id, event })
            .await
            .map_err(|_| "the server no longer reads the provider's events")?;
    }
    thread
        .until("the approval is asked", |own| {
            own.db.read(|tx| {
                tx.query_row(
                    "SELECT EXISTS (SELECT 1 FROM orchestration_v2_projection_runtime_requests \
                     WHERE thread_id = ?1 AND status = 'pending')",
                    [THREAD],
                    |row| row.get(0),
                )
            })
        })
        .await?;
    thread.say(true).await?;
    thread.panic_at(Operation::RespondToRuntimeRequest);
    let answer = json!({
        "type": "runtime-request.respond", "commandId": "answer", "threadId": THREAD,
        "requestId": "approval", "decision": "accept",
    });
    thread.accepted(DISPATCH, &answer).await?;
    thread.failed(1, "handed your answer to the agent").await?;
    thread.goes_on(2).await?;
    thread.effects_settled(1).await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_panic_over_a_rollback_shows_on_the_thread_and_the_next_message_goes_through()
-> TestResult {
    let mut thread = Fixture::new(true).await?;
    for ordinal in [1, 2] {
        thread.say(false).await?;
        thread.goes_on(ordinal).await?;
    }
    thread.panic_at(Operation::RollbackThread);
    let scope = tern_server_provider::ids::root_scope(THREAD);
    let rewind = json!({
        "type": "checkpoint.rollback", "commandId": "rewind", "threadId": THREAD, "scopeId": scope,
        "checkpointId": tern_server_provider::ids::checkpoint(&scope, 1), "restoreFiles": false,
    });
    thread.accepted(DISPATCH, &rewind).await?;
    thread.effects_settled(1).await?;
    let shown = thread.payloads(
        "SELECT payload_json FROM orchestration_v2_projection_threads WHERE thread_id = ?1",
    )?;
    says(
        &shown[0]["rollbackFailure"]["message"],
        "went back to this checkpoint",
    );
    assert_eq!(thread.run(2)?["status"], "completed");
    thread.say(false).await?;
    thread.goes_on(3).await
}

/// A run's queue starts once its checkpoint is recorded, so one that could not be recorded left
/// the queued message waiting for another.
#[tokio::test(flavor = "multi_thread")]
async fn a_checkpoint_that_fails_does_not_hold_the_queued_message() -> TestResult {
    let mut thread = Fixture::new(true).await?;
    thread.say(false).await?;
    let first = thread.turn(1).await?;
    thread.say(true).await?;
    thread.own.db.write(|tx| {
        tx.execute_batch(
            "CREATE TRIGGER no_checkpoint BEFORE INSERT ON orchestration_v2_projection_checkpoints \
             BEGIN SELECT RAISE(ABORT, 'synthetic checkpoint failure'); END",
        )
    })?;
    first.finish("completed").await?;
    thread.turn(2).await?;
    let capture: String = thread.own.db.read(|tx| {
        tx.query_row(
            "SELECT status FROM orchestration_v2_effect_outbox \
             WHERE thread_id = ?1 AND effect_type = 'checkpoint.capture'",
            [THREAD],
            |row| row.get(0),
        )
    })?;
    assert_eq!(capture, "failed");
    Ok(())
}
