use std::collections::VecDeque;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};

use jiff::tz::TimeZone;
use serde_json::json;
use tern_protocol::server::DEFAULT_WORKFLOW_AGENT_LIMIT;
use tern_server_store::db::Database;

use super::*;
use crate::workflows::Clock;
use crate::workflows::plan::{Ending, InputKind, Source, Target, Transition};

/// A clock that moves only when a test moves it, in the zone the test puts it in.
struct TestClock {
    now: Mutex<Timestamp>,
    zone: Mutex<TimeZone>,
}

impl TestClock {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            now: Mutex::new("2026-12-20T09:00:00Z".parse().unwrap()),
            zone: Mutex::new(TimeZone::UTC),
        })
    }

    fn advance(&self, by: Duration) {
        let mut now = self.now.lock().unwrap();
        *now = now
            .checked_add(SignedDuration::try_from(by).unwrap())
            .unwrap();
    }
}

impl Clock for TestClock {
    fn now(&self) -> Timestamp {
        *self.now.lock().unwrap()
    }

    fn time_zone(&self) -> TimeZone {
        self.zone.lock().unwrap().clone()
    }
}

/// What the fake does for a step's next attempt.
enum Script {
    Done(Value),
    Fail(&'static str),
    Unknown(&'static str),
    /// Never ends, as a step cut short by a restart.
    Hang,
    /// Ends as told once the test opens the gate.
    Gate(Arc<Notify>, StepOutcome),
    Panic,
}

/// Performs every step as scripted, and as completed with its id when nothing is scripted.
#[derive(Default)]
struct Fake {
    scripts: Mutex<HashMap<String, VecDeque<Script>>>,
    recovery: Mutex<Option<Recovery>>,
    calls: Mutex<Vec<(String, u32)>>,
    /// The run and step of each call, in order.
    order: Mutex<Vec<(String, String)>>,
    /// All each call was given, in order, with those only asked about after a restart.
    given: Mutex<Vec<StepCall>>,
    /// How many agent steps are under way, and the most there have been.
    agents: Arc<[AtomicUsize; 2]>,
    recovered: Mutex<Vec<(String, u32)>>,
    stopped: Mutex<Vec<StepThread>>,
    /// What each look at what a step waits for finds, in order, and the looks there were.
    finds: Mutex<VecDeque<Result<Seen, Unread>>>,
    looks: Mutex<Vec<Watch>>,
    /// What was changed since it was read, of all that an answer approves.
    changed: Mutex<Option<&'static str>>,
}

impl Fake {
    fn new() -> Arc<Self> {
        Arc::default()
    }

    fn script(&self, step: &str, script: Script) {
        self.scripts
            .lock()
            .unwrap()
            .entry(step.to_owned())
            .or_default()
            .push_back(script);
    }

    fn calls(&self) -> Vec<(String, u32)> {
        self.calls.lock().unwrap().clone()
    }

    fn called(&self, step: &str) -> usize {
        self.calls().iter().filter(|(name, _)| name == step).count()
    }

    /// The runs whose `step` was called, in order.
    fn order(&self, step: &str) -> Vec<String> {
        let order = self.order.lock().unwrap();
        order
            .iter()
            .filter(|(_, name)| name == step)
            .map(|(run, _)| run.clone())
            .collect()
    }

    /// What the latest call of `step` was given.
    fn given(&self, step: &str) -> StepCall {
        let given = self.given.lock().unwrap();
        let last = given.iter().rfind(|call| call.step == step);
        last.unwrap_or_else(|| panic!("step {step} did not run"))
            .clone()
    }

    fn most_agents(&self) -> usize {
        self.agents[1].load(Ordering::SeqCst)
    }
}

/// Counts an agent step as under way for as long as its attempt lives.
struct Working(Arc<[AtomicUsize; 2]>);

impl Working {
    fn new(agents: &Arc<[AtomicUsize; 2]>) -> Self {
        let now = agents[0].fetch_add(1, Ordering::SeqCst) + 1;
        agents[1].fetch_max(now, Ordering::SeqCst);
        Self(agents.clone())
    }
}

impl Drop for Working {
    fn drop(&mut self) {
        self.0[0].fetch_sub(1, Ordering::SeqCst);
    }
}

impl Executor for Fake {
    fn execute(&self, call: StepCall) -> Boxed<StepOutcome> {
        // Counted first, for a test that waits for the call to find it counted.
        let working = (call.kind == StepKind::Agent).then(|| Working::new(&self.agents));
        self.given.lock().unwrap().push(call.clone());
        self.calls
            .lock()
            .unwrap()
            .push((call.step.clone(), call.attempt));
        self.order
            .lock()
            .unwrap()
            .push((call.run_id.clone(), call.step.clone()));
        let script = self
            .scripts
            .lock()
            .unwrap()
            .get_mut(&call.step)
            .and_then(VecDeque::pop_front);
        Box::pin(async move {
            let _working = working;
            match script {
                None => StepOutcome::Done {
                    output: json!({ "step": call.step, "input": call.input }),
                    said: None,
                },
                Some(Script::Done(output)) => StepOutcome::Done { output, said: None },
                Some(Script::Fail(reason)) => StepOutcome::Failed(reason.to_owned()),
                Some(Script::Unknown(reason)) => StepOutcome::Unknown(reason.to_owned()),
                Some(Script::Hang) => std::future::pending().await,
                Some(Script::Gate(gate, outcome)) => {
                    gate.notified().await;
                    outcome
                }
                Some(Script::Panic) => panic!("scripted"),
            }
        })
    }

    fn recover(&self, call: StepCall) -> Boxed<Recovery> {
        self.given.lock().unwrap().push(call.clone());
        self.recovered
            .lock()
            .unwrap()
            .push((call.step.clone(), call.attempt));
        let recovery = self.recovery.lock().unwrap().take();
        Box::pin(async move {
            recovery.unwrap_or(Recovery::Ended(StepOutcome::Unknown(
                "the provider did not say.".to_owned(),
            )))
        })
    }

    fn unchanged(&self, _run_id: String, _approved: Value) -> Boxed<Result<(), String>> {
        let changed = self.changed.lock().unwrap().map(str::to_owned);
        Box::pin(async move { changed.map_or(Ok(()), Err) })
    }

    fn look(&self, watch: Watch) -> Boxed<Result<Seen, Unread>> {
        self.looks.lock().unwrap().push(watch);
        let found = self.finds.lock().unwrap().pop_front();
        let found = found.unwrap_or_else(|| {
            Err(Unread {
                why: "GitHub did not answer.".to_owned(),
                retry_at: None,
            })
        });
        Box::pin(async move { found })
    }

    fn stop(&self, thread: StepThread) -> Boxed<()> {
        self.stopped.lock().unwrap().push(thread);
        Box::pin(async {})
    }
}

/// Ask, check the answer, then compare, or stop when the check finds no clear answer.
fn review(input: &Value) -> Result<Plan, String> {
    if !input["question"].is_string() {
        return Err("it needs a question.".to_owned());
    }
    Ok(Plan::new(
        Target::step("ask"),
        vec![
            PlanStep::new("ask", StepKind::Agent, "answer")
                .input("question", InputKind::Text, Source::input("/question"))
                .then(Transition::To(Target::step("check"))),
            PlanStep::new("check", StepKind::Step, "check")
                .after("ask")
                .input("answer", InputKind::Object, Source::output("ask", ""))
                .retryable()
                .then(Transition::Branch {
                    on: "/clear".to_owned(),
                    cases: vec![(
                        json!(false),
                        Target::End(End::new(Ending::Stopped).detail("No clear answer.")),
                    )],
                    otherwise: Target::step("compare"),
                }),
            PlanStep::new("compare", StepKind::Step, "compare")
                .after("ask")
                .then(Transition::To(Target::End(
                    End::new(Ending::Completed).result(Source::output("ask", "/input")),
                ))),
        ],
    ))
}

/// Version 2 of the review: one step, under another id.
fn review_v2(_: &Value) -> Result<Plan, String> {
    Ok(Plan::new(
        Target::step("answer"),
        vec![PlanStep::new("answer", StepKind::Step, "answer")],
    ))
}

fn broken(_: &Value) -> Result<Plan, String> {
    Ok(Plan::new(
        Target::step("a"),
        vec![PlanStep::new("a", StepKind::Step, "a").after("missing")],
    ))
}

fn templates(versions: &[u32]) -> Templates {
    let mut all = vec![
        Template::new("review", 1, &[], review),
        Template::new("review", 2, &[], review_v2),
    ];
    all.retain(|template| versions.contains(&template.version));
    all.push(Template::new("broken", 1, &[], broken));
    all.push(Template::new("approval", 1, &[], question_tests::approval));
    all.push(Template::new("opinions", 1, &[], parallel_tests::opinions));
    all.push(Template::new("relay", 1, &[], agents_tests::relay));
    all.extend(definitions_tests::templates());
    all.push(fan_out_tests::template());
    all.extend(pools_tests::templates());
    all.extend(triggers_tests::templates());
    all.push(publishing_tests::template());
    Templates::new(all)
}

/// One life of a server on `dir`: its runtime ends with it, and every task it started with it.
fn life<T>(
    dir: &Path,
    versions: &[u32],
    fake: &Arc<Fake>,
    clock: &Arc<TestClock>,
    body: impl AsyncFnOnce(Arc<Engine>) -> T,
) -> T {
    limited_life(
        dir,
        versions,
        fake,
        clock,
        DEFAULT_WORKFLOW_AGENT_LIMIT,
        body,
    )
}

/// A [`life`] in which `agent_limit` agent steps work at once.
fn limited_life<T>(
    dir: &Path,
    versions: &[u32],
    fake: &Arc<Fake>,
    clock: &Arc<TestClock>,
    agent_limit: u32,
    body: impl AsyncFnOnce(Arc<Engine>) -> T,
) -> T {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    let store = WorkflowStore::with_clock(
        Arc::new(Database::open(dir).unwrap()),
        clock.clone() as Arc<dyn Clock>,
    );
    let engine = Engine::new(
        store,
        templates(versions).with_definitions(dir.join("workflows")),
        fake.clone() as Arc<dyn Executor>,
    );
    let result = runtime.block_on(async {
        engine.set_agent_limit(agent_limit);
        // Enable directly so the startup sweep below is the only one running.
        engine.enabled.send_replace(true);
        engine.sweep().await.unwrap();
        body(engine).await
    });
    drop(runtime);
    result
}

fn new_run(key: &str, question: &str) -> NewRun {
    NewRun {
        workflow: "review".to_owned(),
        version: 1,
        idempotency_key: key.to_owned(),
        title: String::new(),
        input: json!({ "question": question }),
        subject: None,
    }
}

async fn started(engine: &Arc<Engine>, key: &str) -> String {
    engine
        .start(new_run(key, "why"))
        .await
        .unwrap()
        .0
        .summary
        .id
}

async fn summary(engine: &Engine, id: &str) -> RunSummary {
    engine.store.run(id).unwrap().unwrap().summary
}

/// Waits until the fake has been asked to run `step` `times` times.
async fn until_called(fake: &Fake, step: &str, times: usize) {
    tokio::time::timeout(Duration::from_secs(10), async {
        while fake.called(step) < times {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("step {step} did not run {times} times: {:?}", fake.calls()));
}

fn statuses(engine: &Engine, id: &str) -> Vec<(String, StepStatus, u32)> {
    engine
        .store
        .steps(id)
        .unwrap()
        .into_iter()
        .map(|step| (step.name, step.status, step.attempts))
        .collect()
}

fn step_status(name: &str, status: StepStatus, attempts: u32) -> (String, StepStatus, u32) {
    (name.to_owned(), status, attempts)
}

#[test]
fn a_run_follows_its_plan_through_its_branches_to_its_end() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, clock) = (Fake::new(), TestClock::new());
    life(dir.path(), &[1], &fake, &clock, async |engine| {
        fake.script("check", Script::Done(json!({ "clear": true })));
        let id = started(&engine, "clear").await;
        engine.idle().await;
        let run = summary(&engine, &id).await;
        assert_eq!(run.status, RunStatus::Completed);
        // The result is read from the first step's output, as the plan says.
        assert_eq!(run.result, Some(json!({ "question": "why" })));
        assert_eq!(
            fake.calls(),
            [
                ("ask".into(), 1),
                ("check".into(), 1),
                ("compare".into(), 1)
            ]
        );

        fake.script("check", Script::Done(json!({ "clear": false })));
        let id = started(&engine, "unclear").await;
        engine.idle().await;
        let run = summary(&engine, &id).await;
        assert_eq!(
            (run.status, run.detail.as_deref()),
            (RunStatus::Stopped, Some("No clear answer."))
        );
        assert_eq!(fake.called("compare"), 1);

        // Starting again under a key returns its run and runs nothing.
        let (again, created) = engine.start(new_run("clear", "why")).await.unwrap();
        assert!(!created);
        assert_eq!(again.summary.status, RunStatus::Completed);
        engine.idle().await;
        assert_eq!(fake.called("ask"), 2);
    });
}

#[test]
fn a_run_starts_only_from_a_plan_that_can_run() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, clock) = (Fake::new(), TestClock::new());
    life(dir.path(), &[1], &fake, &clock, async |engine| {
        let mut unknown = new_run("k", "why");
        unknown.version = 3;
        let error = engine.start(unknown).await.unwrap_err();
        assert!(matches!(
            error,
            EngineError::NotRegistered { version: 3, .. }
        ));
        assert!(error.to_string().contains("it has version 1."));

        let mut no_question = new_run("k", "why");
        no_question.input = json!({});
        assert!(matches!(
            engine.start(no_question).await,
            Err(EngineError::Input { .. })
        ));

        let mut broken = new_run("k", "why");
        broken.workflow = "broken".to_owned();
        assert!(matches!(
            engine.start(broken).await,
            Err(EngineError::Plan {
                error: PlanError::UnknownStep { .. },
                ..
            })
        ));

        // A step whose input is not of its declared type is never dispatched.
        fake.script("ask", Script::Done(json!("not an object")));
        let id = started(&engine, "typed").await;
        engine.idle().await;
        let run = summary(&engine, &id).await;
        assert_eq!((run.status, run.held), (RunStatus::Paused, true));
        assert!(
            run.detail
                .unwrap()
                .contains("its input answer should be an object but is text")
        );
        assert_eq!(fake.called("check"), 0);

        assert_eq!(engine.store.runs(None, 10).unwrap().len(), 1);
    });
}

#[test]
fn a_restart_goes_on_from_the_last_checkpoint_without_repeating_steps() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, clock) = (Fake::new(), TestClock::new());

    // After a checkpoint: the first step completed, and the server stopped in the second.
    fake.script("check", Script::Hang);
    let after = life(dir.path(), &[1], &fake, &clock, async |engine| {
        let after = started(&engine, "after").await;
        until_called(&fake, "check", 1).await;
        after
    });
    assert_eq!(fake.calls(), [("ask".into(), 1), ("check".into(), 1)]);
    // Before dispatch: the run was recorded, and the server stopped before its first step.
    let before = WorkflowStore::with_clock(
        Arc::new(Database::open(dir.path()).unwrap()),
        clock.clone() as Arc<dyn Clock>,
    )
    .start(&new_run("before", "why"))
    .unwrap()
    .0
    .summary
    .id;

    fake.script("check", Script::Done(json!({ "clear": true })));
    fake.script("check", Script::Done(json!({ "clear": true })));
    life(dir.path(), &[1], &fake, &clock, async |engine| {
        engine.idle().await;
        for id in [&before, &after] {
            assert_eq!(summary(&engine, id).await.status, RunStatus::Completed);
        }
        // The completed step stayed done; the retryable one ran again in a new attempt.
        assert_eq!(
            statuses(&engine, &after),
            [
                step_status("ask", StepStatus::Completed, 1),
                step_status("check", StepStatus::Completed, 2),
                step_status("compare", StepStatus::Completed, 1),
            ]
        );
        assert_eq!(fake.called("ask"), 2);
        // Only a step that may not run twice is asked about.
        assert!(fake.recovered.lock().unwrap().is_empty());
    });
}

#[test]
fn a_dispatched_step_whose_outcome_is_lost_is_interrupted_until_a_person_resumes() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, clock) = (Fake::new(), TestClock::new());
    fake.script("ask", Script::Hang);
    let (lost, other) = life(dir.path(), &[1], &fake, &clock, async |engine| {
        let lost = started(&engine, "lost").await;
        until_called(&fake, "ask", 1).await;
        fake.script("ask", Script::Hang);
        let other = started(&engine, "other").await;
        until_called(&fake, "ask", 2).await;
        (lost, other)
    });

    // After dispatch: the first run's agent cannot say how its turn ended.
    life(dir.path(), &[1], &fake, &clock, async |engine| {
        engine.idle().await;
        let run = summary(&engine, &lost).await;
        assert_eq!((run.status, run.held), (RunStatus::Paused, true));
        let detail = run.detail.clone().unwrap();
        assert!(detail.starts_with("Step ask was interrupted: the provider did not say."));
        assert!(detail.contains("resume the run to run it again"));
        assert_eq!(
            statuses(&engine, &lost),
            [step_status("ask", StepStatus::Interrupted, 1)]
        );
        assert_eq!(Engine::resumes_at(&run), None);
        // The other run was asked about too, and waits as well.
        assert_eq!(summary(&engine, &other).await.status, RunStatus::Paused);
        assert_eq!(fake.called("ask"), 2);

        // A sweep, or a day, does not run an interrupted step again; a person does.
        clock.advance(Duration::from_secs(24 * 60 * 60));
        engine.sweep().await.unwrap();
        engine.idle().await;
        assert_eq!(fake.called("ask"), 2);
        fake.script("check", Script::Done(json!({ "clear": true })));
        assert!(engine.resume(&lost).await.unwrap());
        engine.idle().await;
        assert_eq!(summary(&engine, &lost).await.status, RunStatus::Completed);
        assert_eq!(
            statuses(&engine, &lost)[0],
            step_status("ask", StepStatus::Completed, 2)
        );

        // An agent that loses its turn while the server runs is interrupted the same way.
        fake.script("ask", Script::Unknown("the connection dropped."));
        let id = started(&engine, "dropped").await;
        engine.idle().await;
        let run = summary(&engine, &id).await;
        assert_eq!((run.status, run.held), (RunStatus::Paused, true));
        assert_eq!(
            statuses(&engine, &id),
            [step_status("ask", StepStatus::Interrupted, 1)]
        );
    });

    // An executor that can tell how the lost attempt ended records it and runs nothing.
    let dir = tempfile::tempdir().unwrap();
    let fake = Fake::new();
    fake.script("ask", Script::Hang);
    let id = life(dir.path(), &[1], &fake, &clock, async |engine| {
        let id = started(&engine, "k").await;
        until_called(&fake, "ask", 1).await;
        id
    });
    *fake.recovery.lock().unwrap() = Some(Recovery::Ended(StepOutcome::Done {
        output: json!({ "input": "recovered" }),
        said: None,
    }));
    fake.script("check", Script::Done(json!({ "clear": true })));
    life(dir.path(), &[1], &fake, &clock, async |engine| {
        engine.idle().await;
        let run = summary(&engine, &id).await;
        assert_eq!(
            (run.status, run.result),
            (RunStatus::Completed, Some(json!("recovered")))
        );
        assert_eq!(*fake.recovered.lock().unwrap(), [("ask".to_owned(), 1)]);
        assert_eq!(fake.called("ask"), 1);
    });
}

#[test]
fn a_resumed_run_follows_the_plan_version_it_started_with() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, clock) = (Fake::new(), TestClock::new());
    fake.script("check", Script::Hang);
    let id = life(dir.path(), &[1], &fake, &clock, async |engine| {
        let id = started(&engine, "k").await;
        until_called(&fake, "check", 1).await;
        id
    });

    // Updated to a tern with only version 2: the run pauses and says what to do.
    life(dir.path(), &[2], &fake, &clock, async |engine| {
        engine.idle().await;
        let run = summary(&engine, &id).await;
        assert_eq!((run.status, run.held), (RunStatus::Paused, true));
        assert_eq!(
            run.detail.as_deref(),
            Some(
                "This version of tern does not have version 1 of the review workflow; it has \
                 version 2. Update tern to a version that has it to go on, or cancel the run."
            )
        );
        // Resuming it here pauses it again, and runs nothing.
        assert!(engine.resume(&id).await.unwrap());
        engine.idle().await;
        assert_eq!(summary(&engine, &id).await.status, RunStatus::Paused);
    });
    assert_eq!(fake.called("answer"), 0);

    // With both versions, it goes on with version 1's steps.
    fake.script("check", Script::Done(json!({ "clear": true })));
    life(dir.path(), &[1, 2], &fake, &clock, async |engine| {
        assert!(engine.resume(&id).await.unwrap());
        engine.idle().await;
        assert_eq!(summary(&engine, &id).await.status, RunStatus::Completed);
        assert_eq!(fake.called("answer"), 0);
        assert_eq!(fake.called("compare"), 1);
    });
}

#[test]
fn a_failing_retryable_step_rests_as_upstream_does_then_waits_for_a_person() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, clock) = (Fake::new(), TestClock::new());
    life(dir.path(), &[1], &fake, &clock, async |engine| {
        for _ in 0..4 {
            fake.script("check", Script::Fail("The disk is full."));
        }
        let id = started(&engine, "k").await;
        engine.idle().await;
        for (tries, rest) in RESUME_AFTER.iter().enumerate() {
            let run = summary(&engine, &id).await;
            assert_eq!((run.status, run.held), (RunStatus::Paused, false));
            assert_eq!(
                run.detail.as_deref(),
                Some(
                    format!(
                        "Step check failed: The disk is full. tern tries it again in {} minutes.",
                        rest.as_secs() / 60
                    )
                    .as_str()
                )
            );
            // Not a moment early.
            clock.advance(*rest - Duration::from_secs(1));
            engine.sweep().await.unwrap();
            engine.idle().await;
            assert_eq!(fake.called("check"), tries + 1);
            clock.advance(Duration::from_secs(1));
            engine.sweep().await.unwrap();
            engine.idle().await;
            assert_eq!(fake.called("check"), tries + 2);
        }
        let run = summary(&engine, &id).await;
        assert_eq!((run.status, run.held), (RunStatus::Paused, true));
        assert!(
            run.detail
                .unwrap()
                .starts_with("Step check failed 4 times in a row")
        );
        clock.advance(Duration::from_secs(7 * 24 * 60 * 60));
        engine.sweep().await.unwrap();
        engine.idle().await;
        assert_eq!(fake.called("check"), 4);

        // A person's resume tries again, and progress clears the count.
        assert!(engine.resume(&id).await.unwrap());
        engine.idle().await;
        let run = summary(&engine, &id).await;
        assert_eq!((run.status, run.pauses), (RunStatus::Completed, 0));

        // A step that is not retryable waits for a person after its first failure.
        fake.script("ask", Script::Fail("The provider refused."));
        let id = started(&engine, "agent").await;
        engine.idle().await;
        let run = summary(&engine, &id).await;
        assert_eq!((run.status, run.held), (RunStatus::Paused, true));
        assert_eq!(Engine::resumes_at(&run), None);
    });
}

#[test]
fn concurrent_resumes_run_a_step_once() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, clock) = (Fake::new(), TestClock::new());
    life(dir.path(), &[1], &fake, &clock, async |engine| {
        fake.script("check", Script::Fail("Busy."));
        let gate = Arc::new(Notify::new());
        fake.script(
            "check",
            Script::Gate(
                gate.clone(),
                StepOutcome::Done {
                    output: json!({ "clear": true }),
                    said: None,
                },
            ),
        );
        let id = started(&engine, "k").await;
        engine.idle().await;
        clock.advance(RESUME_AFTER[0]);

        let resumes = (0..8).map(|_| {
            let engine = engine.clone();
            let id = id.clone();
            tokio::spawn(async move { engine.resume(&id).await.unwrap() })
        });
        let sweeps = (0..4).map(|_| {
            let engine = engine.clone();
            tokio::spawn(async move { engine.sweep().await.unwrap() })
        });
        let sweeps: Vec<_> = sweeps.collect();
        let mut resumed = 0;
        for resume in resumes.collect::<Vec<_>>() {
            resumed += usize::from(resume.await.unwrap());
        }
        for sweep in sweeps {
            sweep.await.unwrap();
        }
        assert!(resumed <= 1);
        until_called(&fake, "check", 2).await;
        // Asked for again while its step runs, the run is still driven once.
        engine.sweep().await.unwrap();
        assert!(!engine.resume(&id).await.unwrap());
        gate.notify_one();
        engine.idle().await;
        assert_eq!(summary(&engine, &id).await.status, RunStatus::Completed);
        assert_eq!(fake.called("check"), 2);
        assert_eq!(
            statuses(&engine, &id)[1],
            step_status("check", StepStatus::Completed, 2)
        );
    });
}

#[test]
fn a_cancelled_run_stays_cancelled() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, clock) = (Fake::new(), TestClock::new());
    fake.script("ask", Script::Hang);
    let id = life(dir.path(), &[1], &fake, &clock, async |engine| {
        let id = started(&engine, "k").await;
        until_called(&fake, "ask", 1).await;
        let thread = StepThread {
            thread_id: "thread-1".to_owned(),
            environment_id: None,
            turn_id: Some("turn-1".to_owned()),
        };
        engine.store.step_thread(&id, "ask", 1, &thread).unwrap();
        engine.cancel(&id).await.unwrap();
        // The step's turn is stopped, and its drive lets go of the run.
        engine.idle().await;
        assert_eq!(*fake.stopped.lock().unwrap(), [thread]);
        let run = summary(&engine, &id).await;
        assert_eq!(
            (run.status, run.detail.as_deref()),
            (RunStatus::Cancelled, Some("Cancelled by you."))
        );
        assert!(matches!(
            engine.resume(&id).await,
            Err(EngineError::Store(StoreError::Ended { .. }))
        ));
        assert!(matches!(
            engine.cancel(&id).await,
            Err(EngineError::Store(StoreError::Ended { .. }))
        ));
        id
    });
    life(dir.path(), &[1], &fake, &clock, async |engine| {
        engine.sweep().await.unwrap();
        engine.idle().await;
        assert_eq!(summary(&engine, &id).await.status, RunStatus::Cancelled);
        assert_eq!(fake.calls(), [("ask".into(), 1)]);
    });
}

#[test]
fn turned_off_the_running_step_finishes_and_nothing_new_starts() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, clock) = (Fake::new(), TestClock::new());
    life(dir.path(), &[1], &fake, &clock, async |engine| {
        let gate = Arc::new(Notify::new());
        fake.script(
            "ask",
            Script::Gate(
                gate.clone(),
                StepOutcome::Done {
                    output: json!({ "input": "kept" }),
                    said: Some("Done.".to_owned()),
                },
            ),
        );
        let id = started(&engine, "k").await;
        until_called(&fake, "ask", 1).await;
        engine.set_enabled(false);
        gate.notify_one();
        engine.idle().await;
        let run = summary(&engine, &id).await;
        assert_eq!(
            (run.status, run.held, run.detail.as_deref()),
            (RunStatus::Paused, true, Some(TURNED_OFF))
        );
        assert_eq!(
            statuses(&engine, &id),
            [step_status("ask", StepStatus::Completed, 1)]
        );

        // Off, nothing starts or resumes, and the runs stay as they are.
        assert!(matches!(
            engine.start(new_run("new", "why")).await,
            Err(EngineError::Off)
        ));
        assert!(matches!(engine.resume(&id).await, Err(EngineError::Off)));
        engine.sweep().await.unwrap();
        engine.idle().await;
        assert_eq!(fake.calls(), [("ask".into(), 1)]);
        assert_eq!(engine.store.runs(None, 10).unwrap().len(), 1);

        // On again, a person resumes it, and it goes on from its checkpoint.
        engine.set_enabled(true);
        engine.idle().await;
        assert_eq!(summary(&engine, &id).await.status, RunStatus::Paused);
        fake.script("check", Script::Done(json!({ "clear": true })));
        assert!(engine.resume(&id).await.unwrap());
        engine.idle().await;
        let run = summary(&engine, &id).await;
        assert_eq!(
            (run.status, run.result),
            (RunStatus::Completed, Some(json!("kept")))
        );
        assert_eq!(fake.called("ask"), 1);
    });
}

#[test]
fn a_paused_run_finishes_its_step_and_waits_for_its_resume() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, clock) = (Fake::new(), TestClock::new());
    life(dir.path(), &[1], &fake, &clock, async |engine| {
        let gate = Arc::new(Notify::new());
        fake.script(
            "ask",
            Script::Gate(
                gate.clone(),
                StepOutcome::Done {
                    output: json!({ "input": "kept" }),
                    said: None,
                },
            ),
        );
        let id = started(&engine, "k").await;
        until_called(&fake, "ask", 1).await;
        assert!(engine.pause(&id).await.unwrap());
        assert!(!engine.pause(&id).await.unwrap());
        gate.notify_one();
        engine.idle().await;
        let run = summary(&engine, &id).await;
        assert_eq!(
            (run.status, run.held, run.detail.as_deref()),
            (RunStatus::Paused, true, Some(PAUSED_BY_YOU))
        );
        assert_eq!(fake.called("check"), 0);
        clock.advance(Duration::from_secs(24 * 60 * 60));
        engine.sweep().await.unwrap();
        engine.idle().await;
        assert_eq!(fake.called("check"), 0);

        fake.script("check", Script::Done(json!({ "clear": true })));
        assert!(engine.resume(&id).await.unwrap());
        engine.idle().await;
        assert_eq!(summary(&engine, &id).await.status, RunStatus::Completed);
        assert_eq!(fake.called("ask"), 1);
    });
}

// Only tests compile this file. Each says so again for `scripts/crate_size.py`, which looks no
// further than the module it is declared in.
#[cfg(test)]
#[path = "agents_tests.rs"]
mod agents_tests;
#[cfg(test)]
#[path = "coordinators_tests.rs"]
mod coordinators_tests;
#[cfg(test)]
#[path = "definitions_tests.rs"]
mod definitions_tests;
#[cfg(test)]
#[path = "fan_out_tests.rs"]
mod fan_out_tests;
#[cfg(test)]
#[path = "github_tests.rs"]
mod github_tests;
#[cfg(test)]
#[path = "parallel_tests.rs"]
mod parallel_tests;
#[cfg(test)]
#[path = "pools_tests.rs"]
mod pools_tests;
#[cfg(test)]
#[path = "publishing_tests.rs"]
mod publishing_tests;
#[cfg(test)]
#[path = "questions_tests.rs"]
mod question_tests;
#[cfg(test)]
#[path = "triggers_tests.rs"]
mod triggers_tests;
#[cfg(test)]
#[path = "views_tests.rs"]
mod views_tests;
#[cfg(test)]
#[path = "waits_tests.rs"]
mod waits_tests;
