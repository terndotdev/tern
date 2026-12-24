//! The agents a person gives a run's steps: until when a step takes another one, what it does with
//! it, and what stays as it was.

use rusqlite::params;
use tern_protocol::workflow::{WorkflowAgentLock, WorkflowPlanStep};

use super::parallel_tests::{done, gated, until_step};
use super::*;
use crate::workflows::agent::{MODEL_SELECTION, RUNTIME_MODE, THREAD, continuing};
use crate::workflows::agents::{AgentChange, AgentError, Lock, When};
use crate::workflows::plan::{Ask, Choice, MODEL};
use crate::workflows::questions::Person;

/// One agent drafts, another reviews the draft, the first goes on in its thread to fix it, and a
/// person says who did well.
pub(super) fn relay(_: &Value) -> Result<Plan, String> {
    let agent = |id: &str, model: &str, next: &str| {
        PlanStep::new(id, StepKind::Agent, "work")
            .input(MODEL_SELECTION, InputKind::Object, Source::input(model))
            .input(
                RUNTIME_MODE,
                InputKind::Text,
                Source::Value(json!("full-access")),
            )
            .then(Transition::To(Target::step(next)))
    };
    let by = |step: &str| {
        Choice::new(step)
            .description(&format!("By {MODEL}."))
            .by(step)
    };
    let ask = Ask::new(
        Source::Value(json!("Who did well?")),
        vec![by("draft"), by("review")],
    );
    let end = || Target::End(End::new(Ending::Completed));
    Ok(Plan::new(
        Target::step("draft"),
        vec![
            agent("draft", "/maker", "review"),
            agent("review", "/checker", "fix").after("draft"),
            continuing(agent("fix", "/maker", "decide"), "draft"),
            PlanStep::ask("decide", ask)
                .after("fix")
                .then(Transition::choices(
                    vec![("draft", end()), ("review", end())],
                    end(),
                )),
        ],
    ))
}

pub(super) fn agent(name: &str) -> Value {
    json!({ "instanceId": name, "model": format!("{name}-1") })
}

fn relay_run(key: &str) -> NewRun {
    NewRun {
        workflow: "relay".to_owned(),
        input: json!({ "maker": agent("maker"), "checker": agent("checker") }),
        ..new_run(key, "")
    }
}

/// Starts a relay whose draft works in the thread `draft`.
async fn relayed(engine: &Arc<Engine>, key: &str) -> String {
    engine.start(relay_run(key)).await.unwrap().0.summary.id
}

fn drafted() -> StepOutcome {
    done(json!({ "threadId": "draft" }))
}

pub(super) fn change(step: &str, expected: &str, to: &str) -> AgentChange {
    AgentChange {
        step: step.to_owned(),
        expected: Some(agent(expected)),
        agent: Some(agent(to)),
    }
}

pub(super) async fn give(
    engine: &Arc<Engine>,
    run: &str,
    when: When,
    changes: &[AgentChange],
) -> Result<(), AgentError> {
    let who = Person {
        session_id: "session-1".to_owned(),
        label: "Desktop".to_owned(),
        may_start: true,
    };
    engine.change_agents(run, changes.to_vec(), when, who).await
}

/// The agent the step's latest call was given.
pub(super) fn worked(fake: &Fake, step: &str) -> Value {
    fake.given(step).input[MODEL_SELECTION].clone()
}

/// The step as clients read it in the run's plan.
async fn planned(engine: &Engine, run: &str, step: &str) -> WorkflowPlanStep {
    let plan = engine.detail(run).await.unwrap().plan.unwrap();
    let mut steps = plan.steps.into_iter();
    steps.find(|has| has.name == step).unwrap()
}

/// The model of the step as clients read it, and whether it takes another.
pub(super) async fn shown(
    engine: &Engine,
    run: &str,
    step: &str,
) -> (Option<String>, bool, Option<WorkflowAgentLock>) {
    let step = planned(engine, run, step).await;
    let model = step.model_selection.map(|selection| selection.0);
    let model = model.map(|model| model["instanceId"].as_str().unwrap().to_owned());
    (model, step.agent_editable, step.agent_lock)
}

pub(super) fn open(model: &str) -> (Option<String>, bool, Option<WorkflowAgentLock>) {
    (Some(model.to_owned()), true, None)
}

pub(super) fn locked(
    model: &str,
    lock: WorkflowAgentLock,
) -> (Option<String>, bool, Option<WorkflowAgentLock>) {
    (Some(model.to_owned()), false, Some(lock))
}

fn thread(id: &str) -> StepThread {
    StepThread {
        thread_id: id.to_owned(),
        environment_id: None,
        turn_id: Some(format!("{id}-turn")),
    }
}

#[test]
fn a_change_and_the_start_of_its_step_never_both_win() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, clock) = (Fake::new(), TestClock::new());
    life(dir.path(), &[1], &fake, &clock, async |engine| {
        let begin = async |run: &str| {
            let run = run.to_owned();
            let begun = engine
                .store
                .blocking(move |store| store.step_begun(&run, "draft", StepKind::Agent, &[], false))
                .await
                .unwrap();
            begun.agents.given("draft").cloned()
        };
        let changes = [change("draft", "maker", "other")];
        let refused = |changed: &Result<(), AgentError>| {
            matches!(
                changed,
                Err(AgentError::Started { step, lock: Lock::Running }) if step == "draft"
            )
        };
        // Recorded and not carried on, so the step begins when the test says so.
        let recorded = |key: &str| engine.store.start(&relay_run(key)).unwrap().0.summary.id;

        let first = recorded("changed first");
        give(&engine, &first, When::Ahead, &changes).await.unwrap();
        assert_eq!(begin(&first).await, Some(agent("other")));

        let second = recorded("begun first");
        assert_eq!(begin(&second).await, None);
        assert!(refused(
            &give(&engine, &second, When::Ahead, &changes).await
        ));
        assert_eq!(engine.store.assigned(&second).unwrap().given("draft"), None);

        for at in 0..40 {
            let run = recorded(&format!("at once {at}"));
            let (changed, given) = if at % 2 == 0 {
                tokio::join!(give(&engine, &run, When::Ahead, &changes), begin(&run))
            } else {
                let (given, changed) =
                    tokio::join!(begin(&run), give(&engine, &run, When::Ahead, &changes));
                (changed, given)
            };
            assert!(changed.is_ok() || refused(&changed), "{changed:?}");
            assert_eq!(given, changed.is_ok().then(|| agent("other")));
        }
    });
}

#[test]
fn a_step_in_line_takes_another_agent_only_before_it_first_starts() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, clock) = (Fake::new(), TestClock::new());
    limited_life(dir.path(), &[1], &fake, &clock, 1, async |engine| {
        // Another run has the one place agents work in.
        let taken = async |key: &str| {
            let gate = gated(&fake, "ask", done(json!({})));
            let run = started(&engine, key).await;
            until_step(&engine, &run, "ask", StepStatus::Running).await;
            gate
        };
        let gate = taken("first").await;
        let run = relayed(&engine, "k").await;
        until_step(&engine, &run, "draft", StepStatus::Queued).await;
        assert_eq!(shown(&engine, &run, "draft").await, open("maker"));
        let to_other = [change("draft", "maker", "other")];
        give(&engine, &run, When::Ahead, &to_other).await.unwrap();
        assert_eq!(shown(&engine, &run, "draft").await, open("other"));

        // It works with the agent it was given in line, and fails.
        fake.script("draft", Script::Fail("The usage limit was reached."));
        gate.notify_one();
        engine.idle().await;
        assert_eq!(worked(&fake, "draft"), agent("other"));
        assert_eq!(
            shown(&engine, &run, "draft").await,
            locked("other", WorkflowAgentLock::Failed)
        );

        // In line again, it goes on with the agent it started with.
        let gate = taken("second").await;
        assert!(engine.resume(&run).await.unwrap());
        until_step(&engine, &run, "draft", StepStatus::Queued).await;
        assert_eq!(
            statuses(&engine, &run),
            [step_status("draft", StepStatus::Queued, 1)]
        );
        let back = [change("draft", "other", "maker")];
        for when in [When::Ahead, When::Again] {
            let error = give(&engine, &run, when, &back).await.unwrap_err();
            assert!(
                matches!(
                    error,
                    AgentError::Started {
                        lock: Lock::Retrying,
                        ..
                    }
                ),
                "{error}"
            );
        }
        assert_eq!(
            shown(&engine, &run, "draft").await,
            locked("other", WorkflowAgentLock::Retrying)
        );
        // The steps after it still take another.
        let ahead = [change("review", "checker", "other")];
        give(&engine, &run, When::Ahead, &ahead).await.unwrap();
        gate.notify_one();
        engine.idle().await;
        assert_eq!(worked(&fake, "draft"), agent("other"));
    });
}

#[test]
fn a_step_that_did_not_finish_is_retried_with_another_agent_in_a_thread_of_its_own() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, clock) = (Fake::new(), TestClock::new());
    life(dir.path(), &[1], &fake, &clock, async |engine| {
        let failed = || StepOutcome::Failed("The usage limit was reached.".to_owned());
        let lost = || StepOutcome::Unknown("the connection dropped.".to_owned());
        // The draft's attempt `number` works in the thread `at`, and ends once it does.
        let works = async |run: &str, number: u32, at: &str, gate: Arc<Notify>| {
            until_step(&engine, run, "draft", StepStatus::Running).await;
            let store = &engine.store;
            store
                .step_thread(run, "draft", number, &thread(at))
                .unwrap();
            gate.notify_one();
            engine.idle().await;
        };
        for (key, first) in [("failed", failed()), ("interrupted", lost())] {
            let gate = gated(&fake, "draft", first);
            let run = relayed(&engine, key).await;
            works(&run, 1, "old", gate).await;
            let to_other = [change("draft", "maker", "other")];

            // It started, so it is no change of a step to come, and one to come is no retry.
            let error = give(&engine, &run, When::Ahead, &to_other).await;
            assert!(matches!(
                error,
                Err(AgentError::Started {
                    lock: Lock::Failed,
                    ..
                })
            ));
            let ahead = [change("review", "checker", "other")];
            let error = give(&engine, &run, When::Again, &ahead).await;
            assert!(matches!(error, Err(AgentError::NotStarted(step)) if step == "review"));
            let stale = [change("draft", "checker", "other")];
            let error = give(&engine, &run, When::Again, &stale).await;
            assert!(matches!(error, Err(AgentError::Stale(step)) if step == "draft"));
            assert_eq!(summary(&engine, &run).await.status, RunStatus::Paused);

            // The new agent leaves the thread of the old one, also when it is refused before it
            // has one of its own.
            fake.script("draft", Script::Fail("The provider is not signed in."));
            give(&engine, &run, When::Again, &to_other).await.unwrap();
            engine.idle().await;
            let leaves = |attempt: u32| {
                let call = fake.given("draft");
                assert_eq!(call.attempt, attempt);
                assert_eq!(call.input[MODEL_SELECTION], agent("other"));
                assert_eq!((call.thread, call.left), (None, Some(thread("old"))));
            };
            leaves(2);
            let gate = gated(&fake, "draft", failed());
            assert!(engine.resume(&run).await.unwrap());
            works(&run, 3, "new", gate).await;
            leaves(3);

            // Retried as it is, it goes on in its own.
            fake.script("draft", Script::Done(json!({ "threadId": "new" })));
            assert!(engine.resume(&run).await.unwrap());
            engine.idle().await;
            let call = fake.given("draft");
            assert_eq!((call.attempt, call.thread), (4, Some(thread("new"))));
            assert_eq!(call.left, None);
            // Only the step it was given to changed its agent, so the one that would go on in its
            // thread as the same agent starts its own.
            assert_eq!(worked(&fake, "review"), agent("checker"));
            assert_eq!(worked(&fake, "fix"), agent("maker"));
            assert!(!fake.given("fix").input.contains_key(THREAD));
            assert_eq!(summary(&engine, &run).await.status, RunStatus::Waiting);
        }
    });
}

#[test]
fn a_retry_that_comes_after_another_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, clock) = (Fake::new(), TestClock::new());
    let run = life(dir.path(), &[1], &fake, &clock, async |engine| {
        fake.script("draft", Script::Fail("The usage limit was reached."));
        let run = relayed(&engine, "k").await;
        engine.idle().await;
        // Someone else resumed it, and its step has yet to begin.
        assert!(engine.store.run_resumed(&run).unwrap());
        let to_other = [change("draft", "maker", "other")];
        let error = give(&engine, &run, When::Again, &to_other).await;
        assert!(matches!(error, Err(AgentError::GoesOn(step)) if step == "draft"));
        assert_eq!(engine.store.assigned(&run).unwrap().given("draft"), None);

        // Turned off, no step is tried again.
        engine.set_enabled(false);
        let error = give(&engine, &run, When::Again, &to_other).await;
        assert!(matches!(error, Err(AgentError::Engine(EngineError::Off))));
        run
    });
    // The step goes on with the agent it had.
    fake.script("draft", Script::Fail("The usage limit was reached."));
    life(dir.path(), &[1], &fake, &clock, async |engine| {
        engine.idle().await;
        assert_eq!(worked(&fake, "draft"), agent("maker"));
        engine.cancel(&run).await.unwrap();
        assert_eq!(
            shown(&engine, &run, "review").await,
            locked("checker", WorkflowAgentLock::Ended)
        );
        for when in [When::Ahead, When::Again] {
            let ahead = [change("draft", "maker", "other")];
            assert!(matches!(
                give(&engine, &run, when, &ahead).await,
                Err(AgentError::Engine(EngineError::Store(
                    StoreError::Ended { .. }
                )))
            ));
        }
    });
}

#[test]
fn changes_are_all_made_or_none_and_only_to_the_agents_they_were_made_from() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, clock) = (Fake::new(), TestClock::new());
    life(dir.path(), &[1], &fake, &clock, async |engine| {
        let gate = gated(&fake, "draft", drafted());
        let run = relayed(&engine, "k").await;
        until_step(&engine, &run, "draft", StepStatus::Running).await;
        let ahead = async |changes: &[AgentChange]| give(&engine, &run, When::Ahead, changes).await;

        let review = change("review", "checker", "other");
        let refused = ahead(&[review.clone(), change("draft", "maker", "other")]).await;
        assert!(matches!(refused, Err(AgentError::Started { step, .. }) if step == "draft"));
        let refused = ahead(&[review.clone(), change("decide", "maker", "other")]).await;
        assert!(matches!(refused, Err(AgentError::NoAgent(step)) if step == "decide"));
        let refused = ahead(&[review.clone(), change("publish", "maker", "other")]).await;
        assert!(matches!(
            refused,
            Err(AgentError::Engine(EngineError::Store(StoreError::NoStep { step, .. })))
                if step == "publish"
        ));
        let refused = ahead(&[review.clone(), review.clone()]).await;
        assert!(matches!(refused, Err(AgentError::Twice(step)) if step == "review"));
        assert!(matches!(ahead(&[]).await, Err(AgentError::NoSteps)));
        assert_eq!(shown(&engine, &run, "review").await, open("checker"));

        // Two people change it from the same agent, and the later one hears of it.
        let theirs = [change("review", "checker", "third")];
        let (one, two) = tokio::join!(ahead(std::slice::from_ref(&review)), ahead(&theirs));
        let (won, late) = match (one, two) {
            (Ok(()), Err(late)) => ("other", late),
            (Err(late), Ok(())) => ("third", late),
            both => panic!("one of them comes first: {both:?}"),
        };
        assert!(matches!(late, AgentError::Stale(step) if step == "review"));
        assert_eq!(shown(&engine, &run, "review").await, open(won));

        // Back to the agent the plan gives it, and nothing is kept of the change.
        let mut back = change("review", won, "");
        back.agent = None;
        let fix = change("fix", "maker", "other");
        ahead(&[back, fix]).await.unwrap();
        assert_eq!(shown(&engine, &run, "review").await, open("checker"));
        assert_eq!(engine.store.assigned(&run).unwrap().given("review"), None);
        gate.notify_one();
        engine.idle().await;
        assert_eq!(worked(&fake, "review"), agent("checker"));
        assert_eq!(worked(&fake, "fix"), agent("other"));
    });
}

#[test]
fn a_change_outlives_the_server_and_leaves_what_has_run_as_it_was() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, clock) = (Fake::new(), TestClock::new());
    let run = life(dir.path(), &[1], &fake, &clock, async |engine| {
        let gate = gated(&fake, "draft", drafted());
        fake.script("review", Script::Hang);
        let run = relayed(&engine, "k").await;
        until_step(&engine, &run, "draft", StepStatus::Running).await;
        let running = locked("maker", WorkflowAgentLock::Running);
        assert_eq!(shown(&engine, &run, "draft").await, running);
        let changes = [
            change("review", "checker", "other"),
            // The draft was given the same input, and keeps what it ran on.
            change("fix", "maker", "third"),
        ];
        give(&engine, &run, When::Ahead, &changes).await.unwrap();
        gate.notify_one();
        until_called(&fake, "review", 1).await;
        assert_eq!(worked(&fake, "review"), agent("other"));
        run
    });

    // The server is told of the review it lost sight of by the agent that did it.
    *fake.recovery.lock().unwrap() = Some(Recovery::Ended(done(json!({}))));
    fake.given.lock().unwrap().clear();
    life(dir.path(), &[1], &fake, &clock, async |engine| {
        engine.idle().await;
        assert_eq!(fake.recovered.lock().unwrap().len(), 1);
        assert_eq!(worked(&fake, "review"), agent("other"));
        assert_eq!(worked(&fake, "fix"), agent("third"));
        assert!(!fake.given("fix").input.contains_key(THREAD));

        for (step, model) in [("draft", "maker"), ("review", "other"), ("fix", "third")] {
            let completed = locked(model, WorkflowAgentLock::Completed);
            assert_eq!(shown(&engine, &run, step).await, completed);
        }
        // No agent answers the question, so nothing is said of one.
        assert_eq!(shown(&engine, &run, "decide").await, (None, false, None));
        let kept = engine.store.run(&run).unwrap().unwrap();
        assert_eq!(kept.input, relay_run("k").input);
        // The question names who did it, as the plan does.
        let question = engine.store.question(&run, "decide").unwrap().unwrap();
        let choices = question.choices.iter();
        let named: Vec<_> = choices.map(|choice| choice.description.clone()).collect();
        assert_eq!(
            named,
            ["By maker-1.", "By other-1."].map(|by| Some(by.to_owned()))
        );
        let ask = planned(&engine, &run, "decide").await.question.unwrap();
        let choices = ask.choices.into_iter();
        assert_eq!(
            choices.map(|choice| choice.description).collect::<Vec<_>>(),
            named
        );
    });
}

#[test]
fn a_step_does_not_start_with_agents_a_later_version_kept() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, clock) = (Fake::new(), TestClock::new());
    life(dir.path(), &[1], &fake, &clock, async |engine| {
        let run = engine.store.start(&relay_run("k")).unwrap().0.summary.id;
        let later = json!({ "format": 2, "agents": [] }).to_string();
        engine
            .store
            .write(|transaction| -> Result<_, StoreError> {
                let sql = "UPDATE workflow_runs SET tern_agents_json = ?2 WHERE run_id = ?1";
                Ok(transaction.execute(sql, params![run, later])?)
            })
            .unwrap();
        let begun = engine
            .store
            .step_begun(&run, "draft", StepKind::Agent, &[], false);
        assert!(matches!(begun, Err(StoreError::Unreadable(_))));
        assert_eq!(statuses(&engine, &run), []);
    });
}
