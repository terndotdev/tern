//! Branches side by side: how they run, join, fail and go on after a restart.

use super::*;

/// Two agents answer the question, and the comparison joins their answers, the first one first.
pub(super) fn opinions(input: &Value) -> Result<Plan, String> {
    let answer = |id: &str| {
        PlanStep::new(id, StepKind::Agent, "answer")
            .input("question", InputKind::Any, Source::input("/question"))
            .then(Transition::To(Target::step("compare")))
    };
    let mut second = answer("second");
    if input["retryable"] == true {
        second.kind = StepKind::Step;
        second.retryable = true;
    }
    Ok(Plan::new(
        Target::fork(&["first", "second"], "compare"),
        vec![
            answer("first"),
            second,
            PlanStep::new("compare", StepKind::Step, "compare")
                .after("first")
                .after("second")
                .input("a", InputKind::Any, Source::output("first", ""))
                .input("b", InputKind::Any, Source::output("second", ""))
                .then(Transition::To(Target::End(
                    End::new(Ending::Completed).result(Source::output("compare", "/input")),
                ))),
        ],
    ))
}

pub(super) fn opinions_run(key: &str) -> NewRun {
    NewRun {
        workflow: "opinions".to_owned(),
        ..new_run(key, "why")
    }
}

pub(super) fn done(output: Value) -> StepOutcome {
    StepOutcome::Done { output, said: None }
}

/// Has the step's next attempt wait for the gate returned, and then end as `outcome`.
pub(super) fn gated(fake: &Fake, step: &str, outcome: StepOutcome) -> Arc<Notify> {
    let gate = Arc::new(Notify::new());
    fake.script(step, Script::Gate(gate.clone(), outcome));
    gate
}

/// Waits until the run's step is in `status`.
pub(super) async fn until_step(engine: &Engine, run: &str, step: &str, status: StepStatus) {
    let is = || {
        statuses(engine, run)
            .iter()
            .any(|(name, now, _)| name == step && *now == status)
    };
    tokio::time::timeout(Duration::from_secs(10), async {
        while !is() {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "step {step} did not get to {status:?}: {:?}",
            statuses(engine, run)
        )
    });
}

#[test]
fn branches_run_side_by_side_and_join_in_the_order_the_plan_gives() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, clock) = (Fake::new(), TestClock::new());
    life(dir.path(), &[1], &fake, &clock, async |engine| {
        // Whichever branch finishes first, the join reads the same.
        for order in [["first", "second"], ["second", "first"]] {
            let gates = HashMap::from(
                ["first", "second"].map(|step| (step, gated(&fake, step, done(json!(step))))),
            );
            let run = opinions_run(order[0]);
            let id = engine.start(run).await.unwrap().0.summary.id;
            // Both are under way before either ends.
            for step in order {
                until_step(&engine, &id, step, StepStatus::Running).await;
            }
            gates[order[0]].notify_one();
            until_step(&engine, &id, order[0], StepStatus::Completed).await;
            assert_eq!(
                statuses(&engine, &id).len(),
                2,
                "the join waits for {}",
                order[1]
            );
            let run = summary(&engine, &id).await;
            assert_eq!(run.detail, Some(format!("agent {}", order[1])));
            gates[order[1]].notify_one();
            engine.idle().await;
            let run = summary(&engine, &id).await;
            assert_eq!(
                (run.status, run.result),
                (
                    RunStatus::Completed,
                    Some(json!({ "a": "first", "b": "second" }))
                )
            );
        }
        assert_eq!(fake.called("compare"), 2);
    });
}

#[test]
fn a_failed_branch_waits_for_a_person_while_the_one_beside_it_finishes() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, clock) = (Fake::new(), TestClock::new());
    life(dir.path(), &[1], &fake, &clock, async |engine| {
        fake.script("first", Script::Fail("The provider refused."));
        let second = gated(&fake, "second", done(json!("kept")));
        let id = engine.start(opinions_run("k")).await.unwrap().0.summary.id;
        until_step(&engine, &id, "first", StepStatus::Failed).await;
        second.notify_one();
        engine.idle().await;
        let run = summary(&engine, &id).await;
        assert_eq!((run.status, run.held), (RunStatus::Paused, true));
        assert_eq!(
            statuses(&engine, &id),
            [
                step_status("first", StepStatus::Failed, 1),
                step_status("second", StepStatus::Completed, 1),
            ]
        );

        // The resume runs only the branch that failed.
        assert!(engine.resume(&id).await.unwrap());
        engine.idle().await;
        let run = summary(&engine, &id).await;
        assert_eq!(run.status, RunStatus::Completed);
        assert_eq!(run.result.unwrap()["b"], "kept");
        assert_eq!((fake.called("first"), fake.called("second")), (2, 1));

        // A branch that is retried by itself does not take one that needs a person along.
        fake.script("second", Script::Fail("Busy."));
        let first = gated(&fake, "first", StepOutcome::Failed("Refused.".to_owned()));
        let mut run = opinions_run("both");
        run.input = json!({ "question": "why", "retryable": true });
        let id = engine.start(run).await.unwrap().0.summary.id;
        until_step(&engine, &id, "second", StepStatus::Failed).await;
        first.notify_one();
        engine.idle().await;
        let run = summary(&engine, &id).await;
        assert_eq!((run.status, run.held), (RunStatus::Paused, true));
        assert!(
            run.detail
                .unwrap()
                .starts_with("Step first failed: Refused.")
        );
        clock.advance(Duration::from_secs(24 * 60 * 60));
        engine.sweep().await.unwrap();
        engine.idle().await;
        assert_eq!((fake.called("first"), fake.called("second")), (3, 2));
    });
}

#[test]
fn a_restart_goes_on_with_each_branch_where_it_was() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, clock) = (Fake::new(), TestClock::new());
    fake.script("first", Script::Done(json!("kept")));
    fake.script("second", Script::Hang);
    let id = life(dir.path(), &[1], &fake, &clock, async |engine| {
        let id = engine.start(opinions_run("k")).await.unwrap().0.summary.id;
        until_step(&engine, &id, "first", StepStatus::Completed).await;
        until_step(&engine, &id, "second", StepStatus::Running).await;
        id
    });
    *fake.recovery.lock().unwrap() = Some(Recovery::NotStarted);
    life(dir.path(), &[1], &fake, &clock, async |engine| {
        engine.idle().await;
        assert_eq!(summary(&engine, &id).await.status, RunStatus::Completed);
        assert_eq!(
            statuses(&engine, &id),
            [
                step_status("first", StepStatus::Completed, 1),
                step_status("second", StepStatus::Completed, 2),
                step_status("compare", StepStatus::Completed, 1),
            ]
        );
        assert_eq!(*fake.recovered.lock().unwrap(), [("second".to_owned(), 1)]);
    });
}

#[test]
fn a_cancelled_or_turned_off_run_starts_no_further_branch_step() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, clock) = (Fake::new(), TestClock::new());
    life(dir.path(), &[1], &fake, &clock, async |engine| {
        for step in ["first", "second"] {
            fake.script(step, Script::Hang);
        }
        let id = engine
            .start(opinions_run("cancelled"))
            .await
            .unwrap()
            .0
            .summary
            .id;
        until_called(&fake, "second", 1).await;
        engine.cancel(&id).await.unwrap();
        // Both steps under way are let go of, though neither ever ends.
        engine.idle().await;
        assert_eq!(summary(&engine, &id).await.status, RunStatus::Cancelled);

        // Turned off, both finish before the run pauses.
        let gates = ["first", "second"].map(|step| gated(&fake, step, done(json!(step))));
        let id = engine
            .start(opinions_run("off"))
            .await
            .unwrap()
            .0
            .summary
            .id;
        until_called(&fake, "second", 2).await;
        engine.set_enabled(false);
        gates[0].notify_one();
        until_step(&engine, &id, "first", StepStatus::Completed).await;
        // Time for the drive to look at the run again, were it to pause it too early.
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(summary(&engine, &id).await.status, RunStatus::Waiting);
        gates[1].notify_one();
        engine.idle().await;
        let run = summary(&engine, &id).await;
        assert_eq!(
            (run.status, run.detail.as_deref()),
            (RunStatus::Paused, Some(TURNED_OFF))
        );
        assert_eq!(fake.called("compare"), 0);
    });
}

#[test]
fn an_executor_that_panics_interrupts_its_step_and_no_other() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, clock) = (Fake::new(), TestClock::new());
    life(dir.path(), &[1], &fake, &clock, async |engine| {
        fake.script("first", Script::Panic);
        let second = gated(&fake, "second", done(json!("kept")));
        let id = engine.start(opinions_run("k")).await.unwrap().0.summary.id;
        until_step(&engine, &id, "first", StepStatus::Interrupted).await;
        second.notify_one();
        engine.idle().await;
        assert_eq!(
            statuses(&engine, &id)[1],
            step_status("second", StepStatus::Completed, 1)
        );
        let run = summary(&engine, &id).await;
        assert_eq!((run.status, run.held), (RunStatus::Paused, true));
    });
}
