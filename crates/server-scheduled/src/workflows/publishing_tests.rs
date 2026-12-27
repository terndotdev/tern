//! Runs that publish a pull request, through the engine: that nothing goes out before a person
//! confirmed it, whoever starts the run or answers, but as far as the user's settings let it.

use tern_protocol::server::ConfirmPublishing::{self, Always, ExceptDrafts, Never};
use tern_protocol::workflow::WorkflowDecision;
use tern_server_workflow_model::pull_request::{LEAVE, PUBLISH};

use super::definitions_tests::{an_agent, model};
use super::question_tests::{person, pick};
use super::triggers_tests::{HOUR, every, sweep};
use super::*;
use crate::workflows::coordinators::{Coordinator, Refused};
use crate::workflows::definitions::{PUBLISHING, compiled, format};
use crate::workflows::questions::QuestionError;
use crate::workflows::triggers::{Configuration, SkipReason, TriggerError};

const WORKFLOW: &str = "publishing";

/// All that the user can let workflows do.
pub(super) const ALL: WorkflowAutonomy = WorkflowAutonomy {
    agents_start: true,
    triggers_start: true,
    confirm_publishing: Never,
};

/// The example that builds and publishes, which a schedule may start as far as it says.
pub(super) fn template() -> Template {
    let mut content: Value = serde_json::from_str(PUBLISHING).unwrap();
    content["on"] = json!([{ "type": "manual" }, { "type": "schedule" }]);
    compiled(WORKFLOW, 1, format::read(content).unwrap())
}

fn run_of(key: &str) -> NewRun {
    NewRun {
        workflow: WORKFLOW.to_owned(),
        input: json!({ "project": "p", "brief": "Fix it.", "builder": model("maker") }),
        ..new_run(key, "")
    }
}

/// Has the steps of a run come to a pull request, which is a `draft` on GitHub or not.
fn comes_to(fake: &Fake, draft: bool) {
    let words = json!({ "title": "Fix it", "description": "It crashed." });
    let answer = json!({ "threadId": "thread-1", "answer": "Done.", "returns": words });
    fake.script("build", Script::Done(answer));
    fake.script(
        "open/prepare",
        Script::Done(json!({
            "title": "Open a pull request in acme/demo?", "text": "Fix it",
            "draft": { "tree": "t", "draft": draft },
        })),
    );
    fake.script(
        "open",
        Script::Done(json!({
            "repository": "acme/demo", "number": 7, "publishedAt": "2026-12-20T09:00:00Z",
            "url": "https://github.com/acme/demo/pull/7",
        })),
    );
}

async fn started(engine: &Arc<Engine>, key: &str) -> String {
    let run = engine.start(run_of(key)).await.unwrap().0.summary.id;
    engine.idle().await;
    run
}

/// The question the run asks a person before it publishes, if it does.
async fn asked(engine: &Engine, run: &str) -> Option<String> {
    let mut open = engine.questions().await.unwrap().into_iter();
    let question = open.find(|question| question.run_id == run)?;
    assert_eq!(question.step, "open/confirm");
    Some(question.id)
}

/// A run that asks a person whether to publish what it has.
pub(super) async fn asking(engine: &Arc<Engine>, fake: &Fake, key: &str) -> (String, String) {
    comes_to(fake, false);
    let run = started(engine, key).await;
    let question = asked(engine, &run).await.unwrap();
    (run, question)
}

/// Who confirmed the run's pull request, as every client reads it.
async fn decided(engine: &Engine, run: &str) -> WorkflowDecision {
    let steps = engine.detail(run).await.unwrap().steps.into_iter();
    let mut confirms = steps.filter(|step| step.name == "open/confirm");
    confirms.next().and_then(|step| step.decision).unwrap()
}

fn confirming(engine: &Engine, confirm_publishing: ConfirmPublishing) {
    engine.set_autonomy(WorkflowAutonomy {
        confirm_publishing,
        ..WorkflowAutonomy::default()
    });
}

pub(super) async fn doing(engine: &Engine, run: &str) -> (RunStatus, String) {
    let summary = summary(engine, run).await;
    (summary.status, summary.detail.unwrap_or_default())
}

#[test]
fn nothing_is_published_unless_a_person_confirms_it() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, clock) = (Fake::new(), TestClock::new());
    let (run, question) = life(dir.path(), &[1], &fake, &clock, async |engine| {
        asking(&engine, &fake, "left").await
    });
    // The question is still there after a restart, and no agent answers it.
    life(dir.path(), &[1], &fake, &clock, async |engine| {
        let publish = || pick(PUBLISH, None);
        let answered = engine.answer(&run, "open/confirm", &question, publish(), an_agent());
        assert!(matches!(answered.await, Err(QuestionError::AgentRefused)));
        let leave = pick(LEAVE, None);
        let left = engine.answer(&run, "open/confirm", &question, leave, person(true));
        left.await.unwrap();
        engine.idle().await;
        assert_eq!(doing(&engine, &run).await.0, RunStatus::Stopped);

        let (run, question) = asking(&engine, &fake, "withdrawn").await;
        let withdrawn = engine.withdraw(&run, "open/confirm", &question, None, person(true));
        withdrawn.await.unwrap();
        engine.idle().await;
        assert_eq!(doing(&engine, &run).await.0, RunStatus::Stopped);
        assert_eq!(fake.called("open"), 0);

        let (run, question) = asking(&engine, &fake, "confirmed").await;
        let confirmed = engine.answer(&run, "open/confirm", &question, publish(), person(true));
        confirmed.await.unwrap();
        engine.idle().await;
        assert_eq!(fake.called("open"), 1);
        let answer = &fake.given("open").input["confirmed"];
        assert_eq!(answer["approves"], json!({ "tree": "t", "draft": false }));
        assert_eq!(answer["by"]["label"], "Desktop");
        assert!(!decided(&engine, &run).await.automatic);
    });
}

#[test]
fn a_pull_request_goes_out_unasked_only_as_the_settings_say() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, clock) = (Fake::new(), TestClock::new());
    life(dir.path(), &[1], &fake, &clock, async |engine| {
        let mut published = 0;
        for (confirm, draft, asks) in [
            (Always, false, true),
            (Always, true, true),
            (ExceptDrafts, false, true),
            (ExceptDrafts, true, false),
            (Never, false, false),
            (Never, true, false),
        ] {
            confirming(&engine, confirm);
            comes_to(&fake, draft);
            let run = started(&engine, &format!("{confirm:?} {draft}")).await;
            if asks {
                assert!(asked(&engine, &run).await.is_some());
                engine.cancel(&run).await.unwrap();
                // What this one did not come to is not the next one's.
                fake.scripts.lock().unwrap().clear();
                continue;
            }
            published += 1;
            // Exactly what a person would have been shown went out, and nobody is named for it.
            let answer = &fake.given("open").input["confirmed"];
            assert_eq!(answer["approves"], json!({ "tree": "t", "draft": draft }));
            let by = json!({ "setting": "confirmPublishing", "value": confirm });
            assert_eq!(answer["by"], by);
            let decided = decided(&engine, &run).await;
            assert!(decided.automatic && decided.by.is_none());
            assert_eq!(decided.choice.as_deref(), Some(PUBLISH));
            engine.cancel(&run).await.unwrap();
        }
        assert_eq!(fake.called("open"), published);

        // Files that changed since they were read are for a person to look at.
        confirming(&engine, Never);
        comes_to(&fake, true);
        *fake.changed.lock().unwrap() = Some("files in it were changed.");
        let run = started(&engine, "changed").await;
        assert!(asked(&engine, &run).await.is_some());
        assert_eq!(fake.called("open"), published);
    });
}

#[test]
fn a_person_is_asked_after_all_when_the_settings_did_not_get_it_published() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, clock) = (Fake::new(), TestClock::new());
    let run = life(dir.path(), &[1], &fake, &clock, async |engine| {
        // A question that is open stays a person's to answer.
        let (open, _) = asking(&engine, &fake, "open").await;
        engine.set_autonomy(ALL);
        engine.sweep().await.unwrap();
        engine.idle().await;
        assert!(asked(&engine, &open).await.is_some());
        engine.cancel(&open).await.unwrap();
        assert_eq!(fake.called("open"), 0);
        fake.scripts.lock().unwrap().clear();

        fake.script("open", Script::Fail("GitHub did not take it."));
        comes_to(&fake, true);
        let run = started(&engine, "failed").await;
        assert_eq!(doing(&engine, &run).await.0, RunStatus::Paused);
        engine.resume(&run).await.unwrap();
        engine.idle().await;
        let question = asked(&engine, &run).await.unwrap();
        assert_eq!(fake.called("open"), 1);
        let publish = pick(PUBLISH, None);
        let confirmed = engine.answer(&run, "open/confirm", &question, publish, person(true));
        confirmed.await.unwrap();
        engine.idle().await;
        assert_eq!(fake.called("open"), 2);
        let decided = decided(&engine, &run).await;
        assert!(!decided.automatic && decided.by.as_deref() == Some("Desktop"));
        engine.cancel(&run).await.unwrap();

        // The server stops while one goes out.
        fake.scripts.lock().unwrap().clear();
        fake.script("open", Script::Hang);
        comes_to(&fake, true);
        let run = engine.start(run_of("cut short")).await.unwrap();
        until_called(&fake, "open", 3).await;
        run.0.summary.id
    });
    // The user wants to be asked again by the time it starts.
    life(dir.path(), &[1], &fake, &clock, async |engine| {
        engine.idle().await;
        assert!(asked(&engine, &run).await.is_some());
        assert_eq!(fake.called("open"), 3);
        let steps = engine.detail(&run).await.unwrap().steps;
        assert!(steps.iter().all(|step| step.decision.is_none()));
    });
}

#[test]
fn agents_and_schedules_start_what_publishes_only_once_the_user_lets_them() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, clock) = (Fake::new(), TestClock::new());
    life(dir.path(), &[1], &fake, &clock, async |engine| {
        let save = async |id: &str| {
            let configuration = Configuration {
                workflow: WORKFLOW.to_owned(),
                template_version: 1,
                title: "Nightly".to_owned(),
                input: run_of("").input,
                subject: None,
                schedule: every(HOUR),
                github: None,
                enabled: true,
            };
            engine.save_trigger(id, None, configuration).await
        };
        let start = async |key: &str, mode: &str| {
            let agent = Coordinator::unchecked("thread-1", mode, "default");
            engine.start_for(run_of(key), agent).await
        };
        let refused = |started: Result<(Run, bool), EngineError>| match started {
            Err(EngineError::Refused(refused)) => refused,
            other => panic!("an agent was not refused: {other:?}"),
        };
        let publishes = |refused: Refused| matches!(refused, Refused::Publishes { .. });

        let saved = save("nightly").await;
        assert!(matches!(saved, Err(TriggerError::Publishes { .. })));
        assert!(publishes(refused(start("agent", "full-access").await)));
        // What one may do is not the other's to do.
        engine.set_autonomy(WorkflowAutonomy {
            agents_start: false,
            ..ALL
        });
        assert!(publishes(refused(start("agent", "full-access").await)));
        engine.set_autonomy(WorkflowAutonomy {
            triggers_start: false,
            ..ALL
        });
        let saved = save("nightly").await;
        assert!(matches!(saved, Err(TriggerError::Publishes { .. })));
        assert!(fake.calls().is_empty());

        // An agent still starts nothing above its own thread, and is told how its run goes.
        let above = refused(start("agent", "approval-required").await);
        assert!(matches!(above, Refused::Above { .. }));
        engine.set_autonomy(WorkflowAutonomy {
            confirm_publishing: Always,
            ..ALL
        });
        comes_to(&fake, false);
        let (run, _) = start("agent", "full-access").await.unwrap();
        engine.idle().await;
        let run = run.summary.id;
        assert!(asked(&engine, &run).await.is_some());

        // Taken back, it holds for a resume and for a schedule that is saved already.
        save("nightly").await.unwrap();
        engine.set_autonomy(WorkflowAutonomy::default());
        let agent = || Coordinator::unchecked("thread-1", "full-access", "default");
        assert!(engine.pause_for(&run, agent()).await.unwrap());
        let resumed = engine.resume_for(&run, agent()).await;
        assert!(matches!(
            resumed,
            Err(EngineError::Refused(Refused::Publishes { .. }))
        ));
        clock.advance(HOUR);
        sweep(&engine).await;
        let trigger = engine.triggers().await.unwrap().remove(0);
        assert!(trigger.last_run.is_none());
        assert_eq!(trigger.skipped[0].reason, SkipReason::Refused);

        fake.scripts.lock().unwrap().clear();
        comes_to(&fake, false);
        engine.set_autonomy(ALL);
        clock.advance(HOUR);
        sweep(&engine).await;
        let last = engine.triggers().await.unwrap().remove(0).last_run;
        let nightly = last.unwrap().run_id;
        assert!(decided(&engine, &nightly).await.automatic);
        assert_eq!(fake.called("open"), 1);
    });
}
