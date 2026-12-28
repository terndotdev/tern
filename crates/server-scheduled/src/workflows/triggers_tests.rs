//! Runs that start on a schedule, through the engine, on a clock the test moves.

use super::question_tests::{person, pick};
use super::*;
use crate::workflows::Subject;
use crate::workflows::templates::{implement_review, second_opinion};
use crate::workflows::triggers::{Configuration, SkipReason, Trigger, TriggerError};

pub(super) const MINUTE: Duration = Duration::from_secs(60);
pub(super) const HOUR: Duration = Duration::from_secs(60 * 60);
const DAY: Duration = Duration::from_secs(24 * 60 * 60);

/// Sends what it wrote to others as its last step.
fn announce(_: &Value) -> Result<Plan, String> {
    Ok(Plan::new(
        Target::step("write"),
        vec![
            PlanStep::new("write", StepKind::Step, "write")
                .then(Transition::To(Target::step("send"))),
            PlanStep::new("send", StepKind::Agent, "send")
                .after("write")
                .publishes(),
        ],
    ))
}

pub(super) fn templates() -> Vec<Template> {
    vec![Template::new("announce", 1, &[], announce)]
}

fn daily(time: &str) -> Value {
    json!({ "type": "fixed_time", "timeOfDay": time })
}

pub(super) fn every(interval: Duration) -> Value {
    json!({ "type": "interval", "everyMs": u64::try_from(interval.as_millis()).unwrap() })
}

fn configuration(workflow: &str, schedule: Value) -> Configuration {
    Configuration {
        workflow: workflow.to_owned(),
        template_version: 1,
        title: "Morning review".to_owned(),
        input: json!({ "question": "why" }),
        subject: None,
        schedule,
        github: None,
        enabled: true,
    }
}

impl TestClock {
    fn set(&self, at: &str) {
        *self.now.lock().unwrap() = at.parse().unwrap();
    }

    fn move_to(&self, zone: &str) {
        *self.zone.lock().unwrap() = TimeZone::get(zone).unwrap();
    }
}

/// Sweeps as the runner does, and waits until no run goes on.
pub(super) async fn sweep(engine: &Arc<Engine>) {
    engine.sweep().await.unwrap();
    engine.idle().await;
}

pub(super) async fn save(engine: &Engine, id: &str, workflow: &str, schedule: Value) -> Trigger {
    engine
        .save_trigger(id, None, configuration(workflow, schedule))
        .await
        .unwrap()
}

fn trigger(engine: &Engine, id: &str) -> Trigger {
    engine.store.trigger(id).unwrap().unwrap()
}

fn next(engine: &Engine, id: &str) -> Option<String> {
    trigger(engine, id).next_at.map(crate::schedule::iso)
}

/// The occurrences the trigger started a run for, in order.
fn started_for(engine: &Engine, id: &str) -> Vec<String> {
    let runs = engine.store.runs(None, 100).unwrap();
    let mut due: Vec<String> = runs
        .iter()
        .filter_map(|run| {
            let key = run.idempotency_key.strip_prefix("trigger:")?;
            Some(key.strip_prefix(id)?.strip_prefix(':')?.to_owned())
        })
        .collect();
    due.sort();
    due
}

fn skipped(engine: &Engine, id: &str) -> Vec<(String, SkipReason)> {
    trigger(engine, id)
        .skipped
        .into_iter()
        .map(|skipped| (skipped.due_at, skipped.reason))
        .collect()
}

#[test]
fn a_daily_run_keeps_its_wall_clock_time_through_daylight_saving_changes() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, clock) = (Fake::new(), TestClock::new());
    clock.move_to("America/New_York");
    clock.set("2026-03-07T00:00:00Z");
    life(dir.path(), &[1], &fake, &clock, async |engine| {
        // On March 8 the clock goes from 2:00 to 3:00, so 2:30 is an hour later that day.
        save(&engine, "spring", "review", daily("02:30")).await;
        let spring = [
            "2026-03-07T07:30:00.000Z",
            "2026-03-08T07:30:00.000Z",
            "2026-03-09T06:30:00.000Z",
        ];
        for due in spring {
            assert_eq!(next(&engine, "spring").as_deref(), Some(due));
            clock.set(due);
            sweep(&engine).await;
        }
        assert_eq!(started_for(&engine, "spring"), spring);
        engine.delete_trigger("spring").await.unwrap();

        // On November 1 the clock shows 1:55 twice, an hour apart. The server starts that day's
        // run seven minutes late, when 1:55 is about to come again.
        clock.set("2026-10-31T00:00:00Z");
        save(&engine, "autumn", "review", daily("01:55")).await;
        for at in [
            "2026-10-31T05:55:00Z",
            "2026-11-01T06:02:00Z",
            "2026-11-01T06:55:00Z",
        ] {
            clock.set(at);
            sweep(&engine).await;
        }
        assert_eq!(
            started_for(&engine, "autumn"),
            ["2026-10-31T05:55:00.000Z", "2026-11-01T05:55:00.000Z"]
        );
        assert_eq!(
            next(&engine, "autumn").as_deref(),
            Some("2026-11-02T06:55:00.000Z")
        );
    });
}

#[test]
fn an_interval_counts_elapsed_time_and_replays_no_backlog() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, clock) = (Fake::new(), TestClock::new());
    clock.move_to("America/New_York");
    // An hour before the clock goes forward.
    clock.set("2026-03-08T06:00:00Z");
    life(dir.path(), &[1], &fake, &clock, async |engine| {
        save(&engine, "t", "review", every(2 * HOUR)).await;
        clock.advance(2 * HOUR - MINUTE);
        sweep(&engine).await;
        assert!(started_for(&engine, "t").is_empty());
        clock.advance(MINUTE);
        sweep(&engine).await;
        assert_eq!(started_for(&engine, "t"), ["2026-03-08T08:00:00.000Z"]);
        assert_eq!(
            next(&engine, "t").as_deref(),
            Some("2026-03-08T10:00:00.000Z")
        );
    });
    // Three days later one run starts for all that was due, and the next counts from it.
    clock.set("2026-03-11T09:15:00Z");
    life(dir.path(), &[1], &fake, &clock, async |engine| {
        for _ in 0..3 {
            sweep(&engine).await;
        }
        assert_eq!(
            started_for(&engine, "t"),
            ["2026-03-08T08:00:00.000Z", "2026-03-08T10:00:00.000Z"]
        );
        assert_eq!(
            next(&engine, "t").as_deref(),
            Some("2026-03-11T11:15:00.000Z")
        );
        assert!(skipped(&engine, "t").is_empty());
    });
}

#[test]
fn a_time_of_day_missed_by_more_than_ten_minutes_is_skipped() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, clock) = (Fake::new(), TestClock::new());
    clock.move_to("Asia/Seoul");
    // Friday at noon in Seoul.
    clock.set("2026-12-18T03:00:00Z");
    life(dir.path(), &[1], &fake, &clock, async |engine| {
        for id in ["punctual", "late"] {
            save(&engine, id, "review", daily("09:00")).await;
        }
        engine.switch_trigger("late", false).await.unwrap();
    });
    let missed = |day: &str| (format!("2026-12-{day}T00:00:00.000Z"), SkipReason::Missed);

    // The computer was closed over the weekend, and opens on Monday two minutes past nine.
    clock.set("2026-12-21T00:02:00Z");
    life(dir.path(), &[1], &fake, &clock, async |engine| {
        engine.idle().await;
        assert_eq!(
            started_for(&engine, "punctual"),
            ["2026-12-21T00:00:00.000Z"]
        );
        assert_eq!(skipped(&engine, "punctual"), [missed("19"), missed("20")]);
        let detail = &trigger(&engine, "punctual").skipped[0].detail;
        assert!(detail.contains("not running workflows"), "{detail}");
        engine.switch_trigger("late", true).await.unwrap();
    });

    // The day after, it opens eleven minutes past nine.
    clock.set("2026-12-22T00:11:00Z");
    life(dir.path(), &[1], &fake, &clock, async |engine| {
        engine.idle().await;
        assert!(started_for(&engine, "late").is_empty());
        assert_eq!(skipped(&engine, "late"), [missed("22")]);
        assert_eq!(
            next(&engine, "late").as_deref(),
            Some("2026-12-23T00:00:00.000Z")
        );
    });
}

#[test]
fn a_server_that_moves_to_another_zone_keeps_the_time_of_day_there() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, clock) = (Fake::new(), TestClock::new());
    clock.move_to("Asia/Seoul");
    clock.set("2026-12-20T01:00:00Z");
    life(dir.path(), &[1], &fake, &clock, async |engine| {
        let saved = save(&engine, "daily", "review", daily("09:00")).await;
        assert_eq!(saved.time_zone, "Asia/Seoul");
        save(&engine, "interval", "review", every(48 * HOUR)).await;
        assert_eq!(
            next(&engine, "daily").as_deref(),
            Some("2026-12-21T00:00:00.000Z")
        );

        clock.move_to("America/New_York");
        sweep(&engine).await;
        for (id, due) in [
            ("daily", "2026-12-20T14:00:00.000Z"),
            ("interval", "2026-12-22T01:00:00.000Z"),
        ] {
            let moved = trigger(&engine, id);
            assert_eq!(moved.time_zone, "America/New_York");
            assert_eq!(next(&engine, id).as_deref(), Some(due));
            // The person changed nothing.
            assert_eq!(moved.version, 1);
        }

        // What was due before the move still counts: here as missed.
        clock.set("2026-12-20T15:00:00Z");
        clock.move_to("Asia/Seoul");
        sweep(&engine).await;
        assert!(started_for(&engine, "daily").is_empty());
        assert_eq!(
            skipped(&engine, "daily"),
            [("2026-12-20T14:00:00.000Z".to_owned(), SkipReason::Missed)]
        );
        assert_eq!(
            next(&engine, "daily").as_deref(),
            Some("2026-12-21T00:00:00.000Z")
        );
    });
}

#[test]
fn an_occurrence_and_the_next_one_are_saved_together() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, clock) = (Fake::new(), TestClock::new());
    life(dir.path(), &[1], &fake, &clock, async |engine| {
        save(&engine, "t", "review", every(HOUR)).await;
        clock.advance(HOUR);
        // The next occurrence cannot be saved, so its run is not either.
        let sql = "CREATE TRIGGER full BEFORE UPDATE ON workflow_triggers \
                   BEGIN SELECT RAISE(ABORT, 'the disk is full'); END";
        engine.store.write(|tx| tx.execute_batch(sql)).unwrap();
        sweep(&engine).await;
        assert!(engine.store.runs(None, 10).unwrap().is_empty());
        assert_eq!(
            next(&engine, "t").as_deref(),
            Some("2026-12-20T10:00:00.000Z")
        );
        let sql = "DROP TRIGGER full";
        engine.store.write(|tx| tx.execute_batch(sql)).unwrap();

        // The server stops right after both are saved, before the run does anything.
        let due = trigger(&engine, "t");
        let run = engine.store.trigger_fired(&due, None).unwrap().unwrap();
        assert_eq!(trigger(&engine, "t").last_run.unwrap().run_id, run);
        assert!(fake.calls().is_empty());
    });
    life(dir.path(), &[1], &fake, &clock, async |engine| {
        sweep(&engine).await;
        let runs = engine.store.runs(None, 10).unwrap();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].status, RunStatus::Completed);
        assert_eq!(runs[0].title, "Morning review");
        assert_eq!(fake.called("ask"), 1);
        assert_eq!(
            next(&engine, "t").as_deref(),
            Some("2026-12-20T11:00:00.000Z")
        );
    });
}

#[test]
fn sweeps_at_once_start_an_occurrence_once() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, clock) = (Fake::new(), TestClock::new());
    life(dir.path(), &[1], &fake, &clock, async |engine| {
        save(&engine, "t", "review", every(HOUR)).await;
        clock.advance(HOUR);
        let seen = trigger(&engine, "t");
        let sweeps: Vec<_> = (0..8)
            .map(|_| {
                let engine = engine.clone();
                tokio::spawn(async move { engine.sweep().await.unwrap() })
            })
            .collect();
        for sweep in sweeps {
            sweep.await.unwrap();
        }
        engine.idle().await;
        // One that read the trigger before the others started its run, and comes last.
        assert_eq!(engine.store.trigger_fired(&seen, None).unwrap(), None);
        assert_eq!(started_for(&engine, "t"), ["2026-12-20T10:00:00.000Z"]);
        assert!(skipped(&engine, "t").is_empty());
        assert_eq!(fake.called("ask"), 1);

        // The clock is set back, and the schedule turned off and on: 10:00 comes again. Its run
        // does not, also once a person deleted it.
        for left in [1, 0] {
            if left == 0 {
                let run = trigger(&engine, "t").last_run.unwrap().run_id;
                engine.store.delete_run(&run).unwrap();
            }
            clock.set("2026-12-20T09:00:00Z");
            for enabled in [false, true] {
                engine.switch_trigger("t", enabled).await.unwrap();
            }
            clock.advance(HOUR);
            sweep(&engine).await;
            assert_eq!(started_for(&engine, "t").len(), left);
            assert!(skipped(&engine, "t").is_empty());
            assert_eq!(
                next(&engine, "t").as_deref(),
                Some("2026-12-20T11:00:00.000Z")
            );
        }
        // The next one starts as ever.
        clock.advance(HOUR);
        sweep(&engine).await;
        assert_eq!(started_for(&engine, "t"), ["2026-12-20T11:00:00.000Z"]);
    });
}

#[test]
fn an_occurrence_is_skipped_while_the_run_before_it_waits_for_a_person() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, clock) = (Fake::new(), TestClock::new());
    let draft = || Script::Done(json!({ "text": "Version 2 of the notes." }));
    fake.script("draft", draft());
    let first = life(dir.path(), &[1], &fake, &clock, async |engine| {
        save(&engine, "t", "approval", every(HOUR)).await;
        clock.advance(HOUR);
        sweep(&engine).await;
        let first = trigger(&engine, "t").last_run.unwrap().run_id;
        assert_eq!(summary(&engine, &first).await.status, RunStatus::Waiting);
        // Another schedule of the same workflow is not held back by it.
        fake.script("draft", draft());
        save(&engine, "other", "approval", every(HOUR)).await;
        first
    });
    // Also after a restart.
    life(dir.path(), &[1], &fake, &clock, async |engine| {
        clock.advance(HOUR);
        sweep(&engine).await;
        assert_eq!(started_for(&engine, "t").len(), 1);
        assert_eq!(started_for(&engine, "other").len(), 1);
        let skipped_now = trigger(&engine, "t").skipped;
        assert_eq!(skipped_now.len(), 1);
        assert_eq!(skipped_now[0].due_at, "2026-12-20T11:00:00.000Z");
        assert_eq!(skipped_now[0].reason, SkipReason::Overlap);
        assert_eq!(skipped_now[0].run_id.as_ref(), Some(&first));
        let detail = &skipped_now[0].detail;
        assert!(detail.contains("waits for a decision"), "{detail}");

        engine.pause(&first).await.unwrap();
        for _ in 0..30 {
            clock.advance(HOUR);
            sweep(&engine).await;
        }
        // The latest are kept, and say how the run stands by then.
        let skipped_now = trigger(&engine, "t").skipped;
        assert_eq!(skipped_now.len(), 20);
        assert_eq!(skipped_now[19].due_at, "2026-12-21T17:00:00.000Z");
        assert!(skipped_now[19].detail.contains("is paused"));

        // Decided, the run ends, and the next occurrence starts one again.
        engine.resume(&first).await.unwrap();
        let question = engine.store.question(&first, "decide").unwrap().unwrap();
        engine
            .answer(
                &first,
                "decide",
                &question.id,
                pick("ship", None),
                person(true),
            )
            .await
            .unwrap();
        engine.idle().await;
        fake.script("draft", draft());
        clock.advance(HOUR);
        sweep(&engine).await;
        assert_eq!(
            started_for(&engine, "t"),
            ["2026-12-20T10:00:00.000Z", "2026-12-21T18:00:00.000Z"]
        );
    });
}

#[test]
fn nothing_starts_while_the_schedule_or_workflows_are_off() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, clock) = (Fake::new(), TestClock::new());
    life(dir.path(), &[1], &fake, &clock, async |engine| {
        save(&engine, "t", "review", every(HOUR)).await;
        clock.advance(HOUR);
        let off = engine.switch_trigger("t", false).await.unwrap();
        assert_eq!((off.version, off.next_at), (2, None));
        for _ in 0..3 {
            clock.advance(DAY);
            sweep(&engine).await;
        }
        assert!(engine.store.runs(None, 10).unwrap().is_empty());
        assert!(skipped(&engine, "t").is_empty());

        // On again, it counts from now. Turning it on twice does not count again.
        engine.switch_trigger("t", true).await.unwrap();
        clock.advance(30 * MINUTE);
        let on = engine.switch_trigger("t", true).await.unwrap();
        assert_eq!(on.version, 3);
        assert_eq!(
            next(&engine, "t").as_deref(),
            Some("2026-12-23T11:00:00.000Z")
        );

        engine.set_enabled(false);
        clock.advance(HOUR);
        sweep(&engine).await;
        assert!(engine.store.runs(None, 10).unwrap().is_empty());
        engine.set_enabled(true);
        sweep(&engine).await;
        assert_eq!(started_for(&engine, "t"), ["2026-12-23T11:00:00.000Z"]);

        engine.delete_trigger("t").await.unwrap();
        clock.advance(HOUR);
        sweep(&engine).await;
        // Its runs stay.
        assert_eq!(started_for(&engine, "t").len(), 1);
        assert!(matches!(
            engine.switch_trigger("t", true).await,
            Err(TriggerError::NoTrigger(_))
        ));
    });
}

#[test]
fn an_edit_keeps_the_next_occurrence_unless_the_schedule_changes() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, clock) = (Fake::new(), TestClock::new());
    life(dir.path(), &[1], &fake, &clock, async |engine| {
        let made = save(&engine, "t", "review", daily("12:00")).await;
        assert_eq!(made.version, 1);
        clock.advance(HOUR);
        let mut renamed = made.configuration.clone();
        renamed.title = "Noon review".to_owned();
        // The same time of day, spelled as every weekday.
        renamed.schedule["weekdays"] = json!([0, 1, 2, 3, 4, 5, 6]);
        let edited = engine
            .save_trigger("t", Some(1), renamed.clone())
            .await
            .unwrap();
        assert_eq!((edited.version, edited.next_at), (2, made.next_at));
        assert_eq!(trigger(&engine, "t"), edited);

        // Saved as it is, it stays at its version.
        let same = engine.save_trigger("t", Some(2), renamed).await.unwrap();
        assert_eq!(same, edited);

        // An edit made from what it was before changes nothing.
        let stale = engine
            .save_trigger("t", Some(1), configuration("review", every(HOUR)))
            .await;
        assert!(matches!(stale, Err(TriggerError::Changed(_))));
        // Nor does making it once more.
        let again = save(&engine, "t", "review", every(HOUR)).await;
        assert_eq!(again, edited);

        let moved = configuration("review", daily("18:00"));
        engine.save_trigger("t", Some(2), moved).await.unwrap();
        assert_eq!(
            next(&engine, "t").as_deref(),
            Some("2026-12-20T18:00:00.000Z")
        );
        assert!(matches!(
            engine
                .save_trigger("gone", Some(1), configuration("review", every(HOUR)))
                .await,
            Err(TriggerError::NoTrigger(_))
        ));
    });
}

#[test]
fn only_what_can_run_by_itself_is_scheduled() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, clock) = (Fake::new(), TestClock::new());
    life(dir.path(), &[1], &fake, &clock, async |engine| {
        let refused = async |configuration| {
            let error = engine.save_trigger("t", None, configuration).await;
            assert!(engine.triggers().await.unwrap().is_empty());
            error.unwrap_err()
        };
        // It publishes something, so a person confirms each start.
        let error = refused(configuration("announce", every(HOUR))).await;
        assert!(matches!(error, TriggerError::Publishes { .. }));
        for schedule in [
            json!({ "type": "once", "runAt": "2026-12-24T00:00:00Z" }),
            json!({ "type": "webhook" }),
            every(MINUTE / 2),
            daily("24:00"),
            every(367 * DAY),
            json!({ "type": "interval", "everyMs": i64::MAX }),
        ] {
            let error = refused(configuration("review", schedule)).await;
            assert!(matches!(error, TriggerError::Schedule), "{error}");
        }
        let mut no_question = configuration("review", every(HOUR));
        no_question.input = json!({});
        let error = refused(no_question).await;
        assert!(matches!(
            error,
            TriggerError::Engine(EngineError::Input { .. })
        ));
    });
}

#[tokio::test]
async fn the_workflows_tern_comes_with_can_be_scheduled() {
    let dir = tempfile::tempdir().unwrap();
    let store = WorkflowStore::with_clock(
        Arc::new(Database::open(dir.path()).unwrap()),
        TestClock::new(),
    );
    let engine = Engine::new(store, Templates::builtin(), Fake::new());
    let model = json!({ "instanceId": "codex", "model": "gpt-5.5" });
    let mut opinion = configuration(second_opinion::WORKFLOW, daily("09:00"));
    opinion.input = json!({
        second_opinion::PROJECT: "p",
        second_opinion::QUESTION: "Which of the two should go first?",
        second_opinion::FIRST_MODEL: model,
        second_opinion::SECOND_MODEL: model,
        second_opinion::COMPARISON_MODEL: model,
    });
    let mut review = configuration(implement_review::WORKFLOW, daily("09:00"));
    review.input = json!({
        implement_review::PROJECT: "p",
        implement_review::BRIEF: "Update what is out of date.",
        implement_review::IMPLEMENTATION_MODEL: model,
        implement_review::REVIEW_MODEL: model,
    });
    for configuration in [opinion, review] {
        let id = configuration.workflow.clone();
        let saved = engine.save_trigger(&id, None, configuration).await.unwrap();
        assert!(saved.next_at.is_some(), "{id}");
    }
}

#[test]
fn an_occurrence_that_cannot_start_is_skipped_and_says_why() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, clock) = (Fake::new(), TestClock::new());
    life(dir.path(), &[1], &fake, &clock, async |engine| {
        save(&engine, "t", "review", every(HOUR)).await;
        engine
            .store
            .write(|tx| {
                tx.execute_batch(
                    "INSERT INTO projection_projects \
                     (project_id, title, workspace_root, created_at, updated_at, scripts_json, \
                      deleted_at) \
                     VALUES ('p', 'Notes', '/scratch/notes', 'now', 'now', '[]', 'now')",
                )
            })
            .unwrap();
        let mut about = configuration("review", every(HOUR));
        about.subject = Some(Subject {
            kind: "project".to_owned(),
            key: "p".to_owned(),
            address: json!({ "projectId": "p" }),
            title: "Notes".to_owned(),
            url: None,
        });
        engine.save_trigger("project", None, about).await.unwrap();
        clock.advance(HOUR);
        sweep(&engine).await;
        assert_eq!(started_for(&engine, "t").len(), 1);
        assert!(started_for(&engine, "project").is_empty());
        let detail = &trigger(&engine, "project").skipped[0].detail;
        assert!(
            detail.starts_with("The project Notes was deleted."),
            "{detail}"
        );
    });
    // A tern that no longer has the version the schedule was saved with.
    clock.advance(HOUR);
    life(dir.path(), &[2], &fake, &clock, async |engine| {
        engine.idle().await;
        assert_eq!(started_for(&engine, "t").len(), 1);
        let skipped_now = trigger(&engine, "t").skipped;
        assert_eq!(skipped_now[0].reason, SkipReason::Refused);
        let detail = &skipped_now[0].detail;
        assert!(detail.contains("it has version 2."), "{detail}");
        // It can be turned off, but not on.
        engine.switch_trigger("t", false).await.unwrap();
        assert!(matches!(
            engine.switch_trigger("t", true).await,
            Err(TriggerError::Engine(EngineError::NotRegistered { .. }))
        ));
    });
}

#[test]
fn a_record_tern_cannot_read_and_rows_of_t3_code_hold_nothing_back() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, clock) = (Fake::new(), TestClock::new());
    life(dir.path(), &[1], &fake, &clock, async |engine| {
        save(&engine, "newer", "review", every(HOUR)).await;
        save(&engine, "t", "review", every(HOUR)).await;
        engine
            .store
            .write(|tx| {
                tx.execute_batch(
                    "UPDATE workflow_triggers \
                     SET tern_trigger_json = json_set(tern_trigger_json, '$.format', 3) \
                     WHERE trigger_id = 'newer'; \
                     INSERT INTO workflow_triggers (trigger_id, next_at) \
                     VALUES ('nightly/0', '2026-12-20T09:30:00.000Z')",
                )
            })
            .unwrap();
        clock.advance(HOUR);
        sweep(&engine).await;
        assert_eq!(started_for(&engine, "t").len(), 1);
        assert_eq!(engine.store.runs(None, 10).unwrap().len(), 1);
        assert!(matches!(
            engine.triggers().await,
            Err(StoreError::Unreadable(_))
        ));

        engine.delete_trigger("newer").await.unwrap();
        engine.delete_trigger("nightly/0").await.unwrap();
        let listed = engine.triggers().await.unwrap();
        assert_eq!(listed.len(), 1);
        let kept: String = engine
            .store
            .snapshot(|tx| {
                tx.query_row(
                    "SELECT next_at FROM workflow_triggers WHERE trigger_id = 'nightly/0'",
                    [],
                    |row| row.get(0),
                )
            })
            .unwrap();
        assert_eq!(kept, "2026-12-20T09:30:00.000Z");
    });
}
