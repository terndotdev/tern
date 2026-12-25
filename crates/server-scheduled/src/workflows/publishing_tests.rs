//! Runs that publish a pull request, through the engine: that nothing goes out before a person
//! confirmed it, whoever starts the run or answers.

use tern_server_workflow_model::pull_request::{LEAVE, PUBLISH};

use super::definitions_tests::{an_agent, model};
use super::question_tests::{person, pick};
use super::triggers_tests::{HOUR, every};
use super::*;
use crate::workflows::coordinators::{Coordinator, Refused};
use crate::workflows::definitions::{PUBLISHING, compiled, format};
use crate::workflows::questions::QuestionError;
use crate::workflows::triggers::{Configuration, TriggerError};

const WORKFLOW: &str = "publishing";

/// The example that builds and publishes, which a schedule may start as far as it says.
pub(super) fn template() -> Template {
    let mut content: Value = serde_json::from_str(PUBLISHING).unwrap();
    content["on"] = json!([{ "type": "manual" }, { "type": "schedule" }]);
    compiled(WORKFLOW, 1, format::read(content).unwrap())
}

pub(super) fn run_of(key: &str) -> NewRun {
    NewRun {
        workflow: WORKFLOW.to_owned(),
        input: json!({ "project": "p", "brief": "Fix it.", "builder": model("maker") }),
        ..new_run(key, "")
    }
}

/// A run that asks a person whether to publish what it has.
pub(super) async fn asking(engine: &Arc<Engine>, fake: &Fake, key: &str) -> (String, String) {
    let words = json!({ "title": "Fix it", "description": "It crashed." });
    let answer = json!({ "threadId": "thread-1", "answer": "Done.", "returns": words });
    fake.script("build", Script::Done(answer));
    fake.script(
        "open/prepare",
        Script::Done(json!({
            "title": "Open a pull request in acme/demo?", "text": "Fix it", "draft": { "tree": "t" },
        })),
    );
    fake.script(
        "open",
        Script::Done(json!({
            "repository": "acme/demo", "number": 7, "publishedAt": "2026-12-20T09:00:00Z",
            "url": "https://github.com/acme/demo/pull/7",
        })),
    );
    let run = engine.start(run_of(key)).await.unwrap().0.summary.id;
    engine.idle().await;
    let mut open = engine.questions().await.unwrap().into_iter();
    let question = open.find(|question| question.run_id == run).unwrap();
    assert_eq!(question.step, "open/confirm");
    (run, question.id)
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
        assert_eq!(answer["approves"], json!({ "tree": "t" }));
        assert_eq!(answer["by"]["label"], "Desktop");
    });
}

#[test]
fn no_schedule_and_no_agent_starts_what_publishes_a_pull_request() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, clock) = (Fake::new(), TestClock::new());
    life(dir.path(), &[1], &fake, &clock, async |engine| {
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
        let saved = engine.save_trigger("nightly", None, configuration).await;
        assert!(matches!(saved, Err(TriggerError::Publishes { .. })));
        let agent = Coordinator::unchecked("thread-1", "full-access", "default");
        let started = engine.start_for(run_of("agent"), agent).await;
        assert!(matches!(
            started,
            Err(EngineError::Refused(Refused::Publishes { .. }))
        ));
        assert!(fake.calls().is_empty());
    });
}
