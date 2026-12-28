//! What clients read of the runs, and the revision it is read at.

use tern_protocol::ids::WorkflowRunId;
use tern_protocol::workflow::{
    WORKFLOW_HISTORY_PAGE, WorkflowDecisionOutcome, WorkflowRunDetail, WorkflowRunStatus,
    WorkflowRunsSnapshot, WorkflowSkipReason, WorkflowStepStatus, WorkflowWait,
};

use super::question_tests::{asking, person, pick};
use super::triggers_tests::{HOUR, every, save, sweep};
use super::*;
use crate::workflows::store::STEP_RESULT_KEPT;

fn listed(overview: &WorkflowRunsSnapshot) -> Vec<(&str, WorkflowRunStatus)> {
    overview
        .runs
        .iter()
        .map(|run| (run.run_id.as_str(), run.status))
        .collect()
}

async fn ended(engine: &Arc<Engine>, key: &str) -> String {
    let id = started(engine, key).await;
    engine.idle().await;
    id
}

#[test]
fn the_revision_goes_up_only_with_a_change_and_outlives_the_server() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, clock) = (Fake::new(), TestClock::new());
    let last = life(dir.path(), &[1], &fake, &clock, async |engine| {
        let mut changes = engine.store.changes();
        let before = engine.overview().await.unwrap().revision;
        let run = ended(&engine, "k").await;
        assert!(changes.has_changed().unwrap());
        let after = engine.overview().await.unwrap().revision;
        assert_eq!(*changes.borrow_and_update(), after);
        assert!(after > before);

        // None of these changes a record.
        assert!(!engine.start(new_run("k", "why")).await.unwrap().1);
        assert!(!engine.resume(&run).await.unwrap_or_default());
        engine.cancel(&run).await.unwrap_err();
        assert!(!changes.has_changed().unwrap());

        // Nor does the runner that looks again and again at runs with nothing to do.
        asking(&engine, &fake, "waits").await;
        fake.script("check", Script::Fail("the check broke."));
        ended(&engine, "paused").await;
        let idle = engine.overview().await.unwrap();
        for _ in 0..3 {
            engine.sweep().await.unwrap();
            engine.idle().await;
        }
        assert_eq!(engine.overview().await.unwrap(), idle);
        idle.revision
    });
    life(dir.path(), &[1], &fake, &clock, async |engine| {
        assert_eq!(engine.overview().await.unwrap().revision, last);
        ended(&engine, "k2").await;
        assert!(engine.overview().await.unwrap().revision > last);
    });
}

#[test]
fn unfinished_runs_come_first_with_the_steps_they_are_at() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, clock) = (Fake::new(), TestClock::new());
    life(dir.path(), &[1], &fake, &clock, async |engine| {
        let (waiting, question) = asking(&engine, &fake, "a").await;
        fake.script("check", Script::Fail("the check broke."));
        let paused = ended(&engine, "b").await;
        let done = ended(&engine, "c").await;

        let overview = engine.overview().await.unwrap();
        assert_eq!(
            listed(&overview),
            [
                (paused.as_str(), WorkflowRunStatus::Paused),
                (waiting.as_str(), WorkflowRunStatus::Waiting),
                (done.as_str(), WorkflowRunStatus::Completed),
            ]
        );
        let [paused, waiting, done] = overview.runs.as_slice() else {
            unreachable!()
        };
        assert_eq!(paused.current_steps, ["check"]);
        assert!(paused.detail.as_ref().unwrap().contains("the check broke."));
        assert!(
            paused.resumes_at.is_some(),
            "a step that may run again does"
        );
        // What it waits on is a value to word, not the code the records keep.
        assert_eq!(waiting.waits_on, Some(WorkflowWait::Question));
        assert_eq!(waiting.detail, None);
        assert_eq!(waiting.current_steps, ["decide"]);
        assert!(done.current_steps.is_empty());
        assert_eq!(overview.history, None);
        assert_eq!(overview.questions[0].question_id.as_str(), question);
        assert_eq!(overview.questions[0].references[0].step, "draft");
    });
    // A server without the run's version still lists it, and says why it cannot go on.
    life(dir.path(), &[2], &fake, &clock, async |engine| {
        let overview = engine.overview().await.unwrap();
        assert!(overview.runs[0].retired && !overview.runs[1].retired);
        let detail = engine.detail(overview.runs[0].run_id.as_str()).await;
        assert_eq!(detail.unwrap().plan, None);
    });
}

#[test]
fn history_pages_neither_skip_nor_repeat_a_run() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, clock) = (Fake::new(), TestClock::new());
    life(dir.path(), &[1], &fake, &clock, async |engine| {
        let mut all = Vec::new();
        for at in 0..WORKFLOW_HISTORY_PAGE * 2 + 1 {
            all.push(ended(&engine, &format!("k{at}")).await);
            // Runs that ended together have only their ids to go in order by.
            if at % 3 == 0 {
                clock.advance(Duration::from_secs(1));
            }
        }
        let first = engine.overview().await.unwrap();
        assert_eq!(first.runs.len(), WORKFLOW_HISTORY_PAGE);
        clock.advance(Duration::from_secs(1));
        // One that ends while a person pages is on no page after the first.
        ended(&engine, "late").await;

        let mut seen: Vec<WorkflowRunId> = first.runs.into_iter().map(|run| run.run_id).collect();
        let mut next = first.history;
        let mut pages = Vec::new();
        while let Some(before) = next {
            let page = engine.history(Some(before)).await.unwrap();
            pages.push(page.runs.len());
            seen.extend(page.runs.into_iter().map(|run| run.run_id));
            next = page.next;
        }
        assert_eq!(pages, [WORKFLOW_HISTORY_PAGE, 1]);
        let mut seen: Vec<String> = seen.into_iter().map(|id| id.as_str().to_owned()).collect();
        seen.sort();
        all.sort();
        assert_eq!(seen, all);
        assert_eq!(
            engine.history(None).await.unwrap().runs[0].title,
            "review late"
        );
    });
}

#[test]
fn a_pinned_run_stays_in_the_snapshot_and_a_deleted_one_is_in_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, clock) = (Fake::new(), TestClock::new());
    let read = async |engine: &Arc<Engine>| {
        let first = engine.overview().await.unwrap();
        let mut older = Vec::new();
        if first.history.is_some() {
            older = engine.history(first.history.clone()).await.unwrap().runs;
        }
        (first, older)
    };
    let (old, deleted) = life(dir.path(), &[1], &fake, &clock, async |engine| {
        let mut runs = Vec::new();
        for at in 0..WORKFLOW_HISTORY_PAGE + 2 {
            runs.push(ended(&engine, &format!("k{at}")).await);
            clock.advance(Duration::from_secs(1));
        }
        let (first, older) = read(&engine).await;
        assert_eq!((first.runs.len(), older.len()), (WORKFLOW_HISTORY_PAGE, 2));
        assert_eq!(first.history_revision, 0);

        let (old, deleted) = (runs[0].clone(), runs[1].clone());
        engine.store.pin_run(&old, true).unwrap();
        engine.store.rename_run(&old, "The first").unwrap();
        engine.store.delete_run(&deleted).unwrap();
        (old, deleted)
    });
    // As every client reads them that comes back, or that reads them anew.
    life(dir.path(), &[1], &fake, &clock, async |engine| {
        let (first, older) = read(&engine).await;
        let pinned = &first.runs[0];
        assert_eq!(pinned.run_id.as_str(), old);
        assert_eq!(pinned.title, "The first");
        assert_eq!(pinned.started_title.as_deref(), Some("review k0"));
        assert!(pinned.pinned_at.is_some());
        assert_eq!(first.runs.len(), WORKFLOW_HISTORY_PAGE + 1);
        assert_eq!((older, first.history), (Vec::new(), None));
        assert_eq!(first.history_revision, first.revision);
        let gone = engine.detail(&deleted).await;
        assert!(matches!(gone, Err(StoreError::NoRun(_))));

        // Another run changes, and none that has ended.
        ended(&engine, "late").await;
        let later = engine.overview().await.unwrap();
        assert!(later.revision > first.revision);
        assert_eq!(later.history_revision, first.history_revision);

        engine.store.pin_run(&old, false).unwrap();
        let (first, older) = read(&engine).await;
        assert!(first.runs.iter().all(|run| run.run_id.as_str() != old));
        assert_eq!(older.last().unwrap().title, "The first");
        assert_eq!(first.history_revision, first.revision);
    });
}

#[test]
fn a_run_in_detail_shows_its_plan_and_steps_without_who_decided_from_where() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, clock) = (Fake::new(), TestClock::new());
    life(dir.path(), &[1], &fake, &clock, async |engine| {
        let (run, question) = asking(&engine, &fake, "k").await;
        let before = engine.detail(&run).await.unwrap();
        let plan = before.plan.unwrap();
        assert_eq!(plan.start, ["draft"]);
        let decide = plan.steps.iter().find(|step| step.name == "decide");
        let paths: Vec<_> = decide
            .unwrap()
            .next
            .iter()
            .map(|path| (path.when.as_deref(), path.steps.as_slice(), path.ends))
            .collect();
        assert_eq!(
            paths,
            [
                (Some("ship"), ["publish".to_owned()].as_slice(), None),
                (
                    Some("revise"),
                    [].as_slice(),
                    Some(WorkflowRunStatus::Stopped)
                ),
                (None, [].as_slice(), Some(WorkflowRunStatus::Skipped)),
            ]
        );

        let long = "x".repeat(STEP_RESULT_KEPT * 2);
        // A step can pass a whole decision on, and the session in it stays here.
        let by = json!({ "sessionId": "session-1", "label": "Desktop" });
        let output = json!({ "decision": { "by": by }, "page": long });
        fake.script("publish", Script::Done(output));
        engine
            .answer(&run, "decide", &question, pick("ship", None), person(true))
            .await
            .unwrap();
        engine.idle().await;
        let after: WorkflowRunDetail = engine.detail(&run).await.unwrap();
        assert!(after.revision > before.revision);
        assert_eq!(after.run.status, WorkflowRunStatus::Completed);
        let step = |name: &str| after.steps.iter().find(|step| step.name == name).unwrap();
        let decision = step("decide").decision.as_ref().unwrap();
        assert_eq!(decision.outcome, WorkflowDecisionOutcome::Answered);
        assert_eq!(decision.choice.as_deref(), Some("ship"));
        assert_eq!(decision.by.as_deref(), Some("Desktop"));
        // Too long to show, so it is the start of its text.
        let published = step("publish");
        assert_eq!(published.status, WorkflowStepStatus::Completed);
        let shown = published.result.as_ref().unwrap().as_str().unwrap();
        assert!(shown.starts_with(r#"{"decision":{"by":{"label":"Desktop"}},"page":"xxx"#));
        assert!(shown.len() < long.len());
        assert_eq!(after.result, Some(json!("ship")));
        assert!(!serde_json::to_string(&after).unwrap().contains("session-1"));

        let gone = engine.detail("gone").await.unwrap_err();
        assert!(matches!(gone, StoreError::NoRun(_)));
    });
}

#[test]
fn a_schedule_shows_its_last_run_and_the_latest_skipped_occurrence_first() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, clock) = (Fake::new(), TestClock::new());
    let before = life(dir.path(), &[1], &fake, &clock, async |engine| {
        let empty = engine.schedules().await.unwrap();
        save(&engine, "waits", "approval", every(HOUR)).await;
        save(&engine, "later", "review", every(HOUR * 12)).await;
        fake.script("draft", Script::Done(json!({ "text": "The notes." })));
        for _ in 0..3 {
            clock.advance(HOUR);
            sweep(&engine).await;
        }

        let now = engine.schedules().await.unwrap();
        assert!(now.revision > empty.revision);
        assert_eq!(now.time_zone, "UTC");
        let [waits, later] = now.triggers.as_slice() else {
            panic!("they are listed as they were made: {:?}", now.triggers)
        };
        assert_eq!((waits.version, waits.configuration_version), (1, 1));
        assert_eq!(waits.next_at.as_deref(), Some("2026-12-20T13:00:00.000Z"));
        let last = waits.last_run.as_ref().unwrap();
        assert_eq!(last.due_at, "2026-12-20T10:00:00.000Z");
        let skipped: Vec<_> = waits
            .skipped
            .iter()
            .map(|skipped| (skipped.due_at.as_str(), skipped.reason))
            .collect();
        assert_eq!(
            skipped,
            [
                ("2026-12-20T12:00:00.000Z", WorkflowSkipReason::Overlap),
                ("2026-12-20T11:00:00.000Z", WorkflowSkipReason::Overlap),
            ]
        );
        assert_eq!(waits.skipped[0].run_id.as_ref(), Some(&last.run_id));
        assert_eq!((later.workflow.as_str(), later.retired), ("review", false));
        assert!(later.last_run.is_none() && later.skipped.is_empty());
        now
    });
    // A server without its version still lists it, and says that it is gone.
    life(dir.path(), &[2], &fake, &clock, async |engine| {
        let now = engine.schedules().await.unwrap();
        assert_eq!(now.revision, before.revision);
        let retired: Vec<bool> = now.triggers.iter().map(|trigger| trigger.retired).collect();
        assert_eq!(retired, [false, true]);
    });
}
