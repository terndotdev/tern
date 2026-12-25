//! Runs that wait for the pull request they published, through the engine and across restarts: that
//! no wait is lost or looked at for nothing. When one is over is tested where that is decided
//! (`tern_server_workflow_model::pull_request`).

use tern_server_workflow_model::pull_request::{Check, CheckState, PUBLISH, Stands};

use super::publishing_tests::{asking, doing};
use super::question_tests::{person, pick};
use super::triggers_tests::MINUTE;
use super::*;

/// A run whose pull request a person had it publish, which waits for the checks.
async fn waiting(engine: &Arc<Engine>, fake: &Fake, key: &str) -> String {
    let (run, question) = asking(engine, fake, key).await;
    let publish = pick(PUBLISH, None);
    let answered = engine.answer(&run, "open/confirm", &question, publish, person(true));
    answered.await.unwrap();
    engine.idle().await;
    run
}

fn found(state: CheckState) -> Result<Seen, Unread> {
    Ok(Seen {
        stands: Stands::Open,
        commit: "c1".to_owned(),
        checks: vec![Check {
            name: "test".to_owned(),
            state,
            required: true,
            url: None,
        }],
        reviews: Vec::new(),
        lacks_approval: false,
    })
}

/// Looks a minute later, when GitHub says what is `found`.
async fn look(
    engine: &Arc<Engine>,
    fake: &Fake,
    clock: &TestClock,
    found: Option<Result<Seen, Unread>>,
) {
    clock.advance(MINUTE);
    fake.finds.lock().unwrap().extend(found);
    engine.look_at_waits().await.unwrap();
    engine.idle().await;
}

#[test]
fn a_run_waits_for_its_checks_across_restarts_and_goes_on_once() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, clock) = (Fake::new(), TestClock::new());
    let run = life(dir.path(), &[1], &fake, &clock, async |engine| {
        let run = waiting(&engine, &fake, "k").await;
        let waits = (RunStatus::Waiting, "signal checks".to_owned());
        assert_eq!(doing(&engine, &run).await, waits);
        look(&engine, &fake, &clock, Some(found(CheckState::Open))).await;
        // It is looked at once a minute, and not with each sweep.
        engine.look_at_waits().await.unwrap();
        engine.sweep().await.unwrap();
        engine.idle().await;
        assert_eq!(fake.looks.lock().unwrap().len(), 1);
        look(&engine, &fake, &clock, Some(found(CheckState::Failed))).await;
        assert_eq!(doing(&engine, &run).await, waits);
        run
    });
    life(dir.path(), &[1], &fake, &clock, async |engine| {
        engine.idle().await;
        assert_eq!(doing(&engine, &run).await.0, RunStatus::Waiting);
        // What the look before the restart came to still counts.
        look(&engine, &fake, &clock, Some(found(CheckState::Failed))).await;
        assert_eq!(fake.called("fix"), 1);
        let quoted = fake.given("fix").input["quoted:checks"].to_string();
        assert!(
            quoted.contains("1 of the required checks failed"),
            "{quoted}"
        );
        engine.look_at_waits().await.unwrap();
        assert_eq!(fake.looks.lock().unwrap().len(), 3);

        let steps = engine.store.steps(&run).unwrap();
        let checks = steps.iter().find(|step| step.name == "checks").unwrap();
        assert_eq!((checks.status, checks.attempts), (StepStatus::Completed, 1));
        assert_eq!(fake.called("open"), 1);
    });
}

#[test]
fn a_paused_or_cancelled_run_is_not_looked_at_for() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, clock) = (Fake::new(), TestClock::new());
    life(dir.path(), &[1], &fake, &clock, async |engine| {
        let run = waiting(&engine, &fake, "k").await;
        engine.pause(&run).await.unwrap();
        look(&engine, &fake, &clock, None).await;
        assert!(fake.looks.lock().unwrap().is_empty());

        engine.resume(&run).await.unwrap();
        engine.idle().await;
        look(&engine, &fake, &clock, Some(found(CheckState::Passed))).await;
        look(&engine, &fake, &clock, Some(found(CheckState::Passed))).await;
        // Next is the review, which the same pull request waits for.
        let waits = (RunStatus::Waiting, "signal review".to_owned());
        assert_eq!(doing(&engine, &run).await, waits);
        engine.cancel(&run).await.unwrap();
        look(&engine, &fake, &clock, None).await;
        assert_eq!(fake.looks.lock().unwrap().len(), 2);
        let kept = "SELECT COUNT(*) FROM workflow_waits";
        let left = engine.store.snapshot(|transaction| {
            Ok::<i64, StoreError>(transaction.query_row(kept, [], |row| row.get(0))?)
        });
        assert_eq!(left.unwrap(), 0);
    });
}

#[test]
fn a_wait_that_cannot_be_looked_at_says_why_and_is_tried_again() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, clock) = (Fake::new(), TestClock::new());
    life(dir.path(), &[1], &fake, &clock, async |engine| {
        let run = waiting(&engine, &fake, "k").await;
        for _ in 0..30 {
            look(&engine, &fake, &clock, None).await;
            assert_eq!(doing(&engine, &run).await.0, RunStatus::Waiting);
        }
        look(&engine, &fake, &clock, None).await;
        let (status, why) = doing(&engine, &run).await;
        assert_eq!(status, RunStatus::Paused);
        assert!(
            why.contains("GitHub did not answer.") && why.contains("5 minutes"),
            "{why}"
        );

        clock.advance(RESUME_AFTER[0]);
        engine.sweep().await.unwrap();
        engine.idle().await;
        let waits = (RunStatus::Waiting, "signal checks".to_owned());
        assert_eq!(doing(&engine, &run).await, waits);
        look(&engine, &fake, &clock, Some(found(CheckState::Passed))).await;
        look(&engine, &fake, &clock, Some(found(CheckState::Passed))).await;
        assert_eq!(doing(&engine, &run).await.1, "signal review");
        assert_eq!(fake.called("open"), 1);
    });
}
