//! Runs that agents start: what their threads may start and change, and what they are told.

use super::publishing_tests::ALL;
use super::question_tests::{asking, person, pick};
use super::*;
use crate::workflows::coordinators::{self, Coordinator, Notice, Refused, What, owed, told};
use crate::workflows::definitions::{SPLIT, compiled, format};
use tern_server_threads::turns::intake::Limit;

const THREAD: &str = "thread-1";

/// An agent of [`THREAD`] that may do anything.
fn agent() -> Coordinator {
    Coordinator::unchecked(THREAD, "full-access", "default")
}

fn approval(key: &str) -> NewRun {
    NewRun {
        workflow: "approval".to_owned(),
        input: json!({}),
        ..new_run(key, "")
    }
}

fn news(engine: &Engine) -> Vec<Notice> {
    engine.store.snapshot(owed).unwrap()
}

/// Takes everything owed as told, and returns it.
fn tell(engine: &Engine) -> Vec<Notice> {
    let news = news(engine);
    for notice in &news {
        let kept = engine
            .store
            .write(|transaction| told(transaction, &notice.run_id, &notice.key));
        kept.unwrap();
    }
    news
}

fn refused<T: std::fmt::Debug>(result: Result<T, EngineError>) -> Refused {
    match result {
        Err(EngineError::Refused(refused)) => refused,
        other => panic!("an agent was not refused: {other:?}"),
    }
}

#[test]
fn a_coordinator_is_told_each_thing_once_whatever_restarts_come_between() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, clock) = (Fake::new(), TestClock::new());
    let (run, question) = life(dir.path(), &[1], &fake, &clock, async |engine| {
        // Nobody is told of a run that a person started.
        let (_, _) = asking(&engine, &fake, "a person's").await;
        assert_eq!(news(&engine), []);

        fake.script("draft", Script::Done(json!({ "text": "Version 3." })));
        let (run, started) = engine.start_for(approval("k"), agent()).await.unwrap();
        assert!(started);
        assert_eq!(run.summary.coordinator.as_deref(), Some(THREAD));
        let (again, started) = engine.start_for(approval("k"), agent()).await.unwrap();
        assert!(!started);
        assert_eq!(again.summary.id, run.summary.id);
        engine.idle().await;

        let told = tell(&engine);
        assert_eq!(told.len(), 1);
        assert_eq!(told[0].thread_id, THREAD);
        assert_eq!(told[0].what, What::Asks("Ship the draft?".to_owned()));
        let (notification, text) = told[0].words();
        assert_eq!(
            notification["summary"],
            "Workflow run needs a decision: approval k"
        );
        assert!(text.contains(&run.summary.id) && text.contains("Only a person can decide"));
        assert_eq!(news(&engine), []);
        let mut open = engine.questions().await.unwrap().into_iter();
        let question = open.find(|question| question.run_id == run.summary.id);
        (run.summary.id, question.unwrap().id)
    });
    life(dir.path(), &[1], &fake, &clock, async |engine| {
        engine.idle().await;
        // The link and what was told are as they were before the restart.
        assert_eq!(news(&engine), []);
        let shown = engine.detail(&run).await.unwrap().run.coordinator.unwrap();
        assert_eq!(shown.thread_id.as_str(), THREAD);

        let ship = pick("ship", None);
        let answered = engine.answer(&run, "decide", &question, ship, person(true));
        answered.await.unwrap();
        engine.idle().await;
        let ended = news(&engine);
        assert_eq!(ended[0].what, What::Ended(RunStatus::Completed, None));
        assert_eq!(ended.len(), 1);
    });
    // The server stopped before it could tell.
    life(dir.path(), &[1], &fake, &clock, async |engine| {
        assert_eq!(tell(&engine).len(), 1);
        assert_eq!(news(&engine), []);
        // The link goes with the run.
        engine.store.delete_run(&run).unwrap();
        let count = "SELECT COUNT(*) FROM workflow_run_references";
        let left = engine.store.snapshot(|transaction| {
            Ok::<i64, StoreError>(transaction.query_row(count, [], |row| row.get(0))?)
        });
        assert_eq!(left.unwrap(), 0);
    });
}

#[test]
fn a_pause_is_told_when_someone_has_to_act_on_it_and_did_not_choose_it() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, clock) = (Fake::new(), TestClock::new());
    life(dir.path(), &[1], &fake, &clock, async |engine| {
        let start = async |key: &str| {
            let started = engine.start_for(new_run(key, "why"), agent()).await;
            let id = started.unwrap().0.summary.id;
            engine.idle().await;
            id
        };
        fake.script("ask", Script::Fail("the provider failed."));
        let failed = start("failed").await;
        let told = tell(&engine);
        assert_eq!(told.len(), 1);
        let What::Paused(why) = &told[0].what else {
            panic!("{told:?}");
        };
        assert!(why.contains("the provider failed."), "{why}");

        // Paused by a failure again, it is news again.
        fake.script("ask", Script::Fail("the provider failed again."));
        clock.advance(Duration::from_secs(1));
        assert!(engine.resume_for(&failed, agent()).await.unwrap());
        engine.idle().await;
        assert_eq!(tell(&engine).len(), 1);

        // What the thread did itself, or a person did, is not.
        engine.cancel_for(&failed, agent()).await.unwrap();
        let cancelled = summary(&engine, &failed).await;
        assert_eq!(cancelled.status, RunStatus::Cancelled);
        let mut held = Vec::new();
        for key in ["by itself", "by a person"] {
            fake.script("ask", Script::Hang);
            held.push(
                engine
                    .start_for(new_run(key, "why"), agent())
                    .await
                    .unwrap(),
            );
        }
        let [own, other] = [0, 1].map(|index: usize| held[index].0.summary.id.clone());
        assert!(engine.pause_for(&own, agent()).await.unwrap());
        assert!(!engine.pause_for(&own, agent()).await.unwrap());
        assert!(engine.pause(&other).await.unwrap());
        assert_eq!(news(&engine), []);

        // A person's pause is a person's to end, and the run a person ends is news.
        assert_eq!(
            refused(engine.resume_for(&other, agent()).await),
            Refused::PausedByPerson {
                run_id: other.clone()
            }
        );
        engine.cancel(&other).await.unwrap();
        let told = tell(&engine);
        assert_eq!(told.len(), 1);
        assert!(matches!(told[0].what, What::Ended(RunStatus::Cancelled, _)));
        assert!(engine.resume_for(&own, agent()).await.unwrap());
        engine.cancel_for(&own, agent()).await.unwrap();
        assert_eq!(news(&engine), []);
        let ended = engine.cancel_for(&own, agent()).await;
        assert!(matches!(
            ended,
            Err(EngineError::Store(StoreError::Ended { .. }))
        ));
    });
}

#[test]
fn an_agent_changes_only_the_runs_its_thread_started() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, clock) = (Fake::new(), TestClock::new());
    life(dir.path(), &[1], &fake, &clock, async |engine| {
        let (persons, _) = asking(&engine, &fake, "a person's").await;
        fake.script("draft", Script::Done(json!({ "text": "Version 3." })));
        let started = engine.start_for(approval("k"), agent()).await.unwrap();
        engine.idle().await;
        let others = started.0.summary.id;
        let stranger = || Coordinator::unchecked("thread-2", "full-access", "default");
        for (run, by) in [(&persons, agent()), (&others, stranger())] {
            let not_its = Refused::NotItsRun {
                run_id: run.clone(),
            };
            assert_eq!(refused(engine.pause_for(run, by.clone()).await), not_its);
            assert_eq!(refused(engine.resume_for(run, by.clone()).await), not_its);
            assert_eq!(refused(engine.cancel_for(run, by).await), not_its);
            assert_eq!(summary(&engine, run).await.status, RunStatus::Waiting);
        }
        let none = engine.cancel_for("none", agent()).await;
        assert!(matches!(
            none,
            Err(EngineError::Store(StoreError::NoRun(_)))
        ));
    });
}

/// A definition with one agent in the mode `access`.
fn one_agent(access: &str, publishes: bool) -> Template {
    let content = json!({
        "format": 1, "name": "one", "inputs": [{ "name": "project", "type": "project" }],
        "roles": [{ "name": "maker" }],
        "start": "make",
        "steps": [{ "id": "make", "agent": {
            "role": "maker", "access": access, "prompt": "Make it.", "publishes": publishes,
        } }],
    });
    compiled("custom/one", 1, format::read(content).unwrap())
}

#[test]
fn an_agent_starts_no_run_that_goes_past_its_own_thread() {
    let input = json!({ "project": "p", "maker": { "instanceId": "codex", "model": "m" } });
    let within_as = |access: &str, publishes, runtime: &str, interaction: &str, autonomy| {
        let plan = one_agent(access, publishes).plan(&input).unwrap();
        let limit = Limit {
            runtime_mode: runtime.to_owned(),
            interaction_mode: interaction.to_owned(),
        };
        coordinators::within(&plan, "custom/one", &input, &limit, autonomy)
    };
    let within = |access: &str, publishes: bool, runtime: &str, interaction: &str| {
        let strict = WorkflowAutonomy::default();
        within_as(access, publishes, runtime, interaction, strict)
    };
    assert_eq!(
        within("approval-required", false, "approval-required", "default"),
        Ok(())
    );
    assert_eq!(
        within("auto-accept-edits", false, "auto", "default"),
        Ok(())
    );
    let above = within("auto-accept-edits", false, "approval-required", "default");
    assert!(matches!(&above, Err(Refused::Above { step, mode: "runtime", .. }) if step == "make"));
    // The step that stands for the agents of a list is held to it, before any of them is known.
    let split = format::read(serde_json::from_str(SPLIT).unwrap()).unwrap();
    let agent = json!({ "instanceId": "codex", "model": "m" });
    let parts = json!({ "project": "p", "brief": "Tea", "lead": agent, "worker": agent });
    let reads = Limit {
        runtime_mode: "approval-required".to_owned(),
        interaction_mode: "default".to_owned(),
    };
    let above = coordinators::within(&split.plan, "custom/split", &parts, &reads, ALL);
    assert!(matches!(&above, Err(Refused::Above { step, .. }) if step == "worker"));
    // One that only plans starts no agent that does more.
    let above = within("approval-required", false, "full-access", "plan");
    assert!(matches!(
        above,
        Err(Refused::Above {
            mode: "interaction",
            ..
        })
    ));
    // What others would see is a person's to start, whatever the thread may do.
    for (access, publishes) in [("full-access", false), ("auto-accept-edits", true)] {
        assert!(matches!(
            within(access, publishes, "full-access", "default"),
            Err(Refused::Publishes { .. })
        ));
        // Once the user lets agents start it, the thread's modes are still the limit.
        let started = within_as(access, publishes, "full-access", "default", ALL);
        assert_eq!(started, Ok(()));
        let above = within_as(access, publishes, "approval-required", "default", ALL);
        assert!(matches!(above, Err(Refused::Above { .. })));
    }
}

#[test]
fn an_agent_starts_and_resumes_nothing_while_workflows_are_off() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, clock) = (Fake::new(), TestClock::new());
    life(dir.path(), &[1], &fake, &clock, async |engine| {
        fake.script("ask", Script::Fail("the provider failed."));
        let started = engine.start_for(new_run("k", "why"), agent()).await;
        let run = started.unwrap().0.summary.id;
        engine.idle().await;
        engine.set_enabled(false);
        let start = engine.start_for(new_run("other", "why"), agent()).await;
        assert!(matches!(start, Err(EngineError::Off)));
        let resume = engine.resume_for(&run, agent()).await;
        assert!(matches!(resume, Err(EngineError::Off)));
        // Ending it needs no engine to carry it on.
        engine.cancel_for(&run, agent()).await.unwrap();
        assert_eq!(summary(&engine, &run).await.status, RunStatus::Cancelled);
    });
}
