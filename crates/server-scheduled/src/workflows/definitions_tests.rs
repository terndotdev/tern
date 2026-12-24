//! Workflows people and agents define, through the engine.

use super::question_tests::{person, pick};
use super::triggers_tests::{HOUR, every, sweep};
use super::*;
use crate::workflows::definitions::{compiled, format};
use crate::workflows::triggers::{Configuration, TriggerError};

/// A definition whose agent writes, whose person decides and whose agent then goes on with the
/// `last` step.
fn note(last: &str) -> Value {
    let agent = |id: &str, prompt: &str| {
        json!({ "id": id, "agent": {
            "role": "writer", "access": "approval-required", "prompt": prompt,
        } })
    };
    let mut write = agent("write", "Write a note.");
    write["next"] = json!("decide");
    json!({
        "format": 1, "name": "note", "title": "Note",
        "on": [{ "type": "manual" }, { "type": "schedule" }],
        "inputs": [{ "name": "project", "type": "project" }],
        "roles": [{ "name": "writer", "agent": model("maker") }],
        "start": "write",
        "steps": [
            write,
            { "id": "decide", "ask": { "title": "Keep it?", "choices": [
                { "value": "yes", "next": last },
                { "value": "no", "next": { "end": "stopped" } },
            ] } },
            agent(last, "Tidy the note up."),
        ],
    })
}

/// The note as templates that no one has to approve, each with what may start it.
pub(super) fn templates() -> Vec<Template> {
    let on = |workflow: &str, starts: &str| {
        let mut content = note("tidy");
        content["on"] = json!([{ "type": starts }]);
        compiled(workflow, 1, format::read(content).unwrap())
    };
    vec![
        on("noted-by-hand", "manual"),
        on("noted-on-time", "schedule"),
    ]
}

fn model(name: &str) -> Value {
    json!({ "instanceId": name, "model": format!("{name}-1") })
}

fn run_of(workflow: &str, key: &str, version: u32) -> NewRun {
    NewRun {
        workflow: workflow.to_owned(),
        version,
        input: json!({ "project": "p", "writer": model("maker") }),
        ..new_run(key, "")
    }
}

fn hourly(workflow: &str, version: u32) -> Configuration {
    Configuration {
        workflow: workflow.to_owned(),
        template_version: version,
        title: "Notes".to_owned(),
        input: run_of(workflow, "", version).input,
        subject: None,
        schedule: every(HOUR),
        enabled: true,
    }
}

#[test]
fn a_definition_is_carried_out_as_terns_own_templates_are() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, clock) = (Fake::new(), TestClock::new());
    let run = life(dir.path(), &[1], &fake, &clock, async |engine| {
        let run = engine.start(run_of("noted-by-hand", "k", 1)).await.unwrap();
        engine.idle().await;
        assert_eq!(fake.given("write").input["modelSelection"], model("maker"));
        run.0.summary.id
    });
    life(dir.path(), &[1], &fake, &clock, async |engine| {
        let question = engine.questions().await.unwrap().remove(0);
        fake.script("tidy", Script::Done(json!({ "answer": "Done." })));
        let yes = pick("yes", None);
        let answered = engine.answer(&run, "decide", &question.id, yes, person(true));
        answered.await.unwrap();
        engine.idle().await;
        assert_eq!(summary(&engine, &run).await.status, RunStatus::Completed);
        assert_eq!((fake.called("write"), fake.called("tidy")), (1, 1));
    });
}

#[test]
fn a_definition_is_started_only_by_what_it_names() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, clock) = (Fake::new(), TestClock::new());
    life(dir.path(), &[1], &fake, &clock, async |engine| {
        let refused = engine.start(run_of("noted-on-time", "k", 1)).await;
        assert!(matches!(refused, Err(EngineError::NotStartedSo { .. })));
        let save =
            |workflow: &'static str| engine.save_trigger(workflow, None, hourly(workflow, 1));
        let refused = save("noted-by-hand").await;
        assert!(matches!(
            refused,
            Err(TriggerError::Engine(EngineError::NotStartedSo { .. }))
        ));
        save("noted-on-time").await.unwrap();
        clock.advance(HOUR);
        sweep(&engine).await;
        assert_eq!(fake.called("write"), 1);
    });
}
