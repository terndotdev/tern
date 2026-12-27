//! Workflows people and agents define, through the engine: who lets one run, and what a run that
//! has started keeps of it.

use rusqlite::params;
use tern_protocol::workflow::{WorkflowDefinition, WorkflowDefinitionStatus};

use super::parallel_tests::done;
use super::publishing_tests::ALL;
use super::question_tests::{person, pick};
use super::triggers_tests::{HOUR, every, sweep};
use super::*;
use crate::workflows::agents::{AgentChange, When};
use crate::workflows::coordinators::Coordinator;
use crate::workflows::definitions::{DefinitionError, compiled, format};
use crate::workflows::questions::Respondent;
use crate::workflows::triggers::{Configuration, SkipReason, TriggerError};

const WORKFLOW: &str = "custom/note";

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

pub(super) fn model(name: &str) -> Value {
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
        github: None,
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

pub(super) fn an_agent() -> Respondent {
    Respondent::Agent {
        thread_id: "thread-1".to_owned(),
    }
}

/// Saves `content` over what is there, as an agent does, and approves it as a person does.
async fn approve(engine: &Engine, content: Value) {
    let hash = format::hash(&content);
    let there = engine.definition("note").await.ok();
    let there = there.and_then(|there| there.definition.hash);
    engine.save_draft(content, there, an_agent()).await.unwrap();
    let approved = engine.approve_definition("note", &hash, person(true));
    approved.await.unwrap();
}

async fn only(engine: &Engine) -> WorkflowDefinition {
    let mut all = engine.definitions().await.unwrap().definitions;
    assert_eq!(all.len(), 1);
    all.remove(0)
}

/// The versions of the note that runs can start from, as every client reads them.
async fn offered(engine: &Engine) -> Vec<u32> {
    let all = engine.overview().await.unwrap().workflows.into_iter();
    let notes = all.filter(|template| template.name == WORKFLOW);
    notes.map(|template| template.version).collect()
}

fn not_approved<T>(result: Result<T, EngineError>, version: u32) -> bool {
    matches!(result, Err(EngineError::Store(StoreError::NotApproved { version: named, .. }))
        if named == version)
}

#[test]
fn no_run_starts_from_a_definition_until_a_person_approves_what_it_says() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, clock) = (Fake::new(), TestClock::new());
    life(dir.path(), &[1], &fake, &clock, async |engine| {
        let hash = format::hash(&note("tidy"));
        let saved = engine.save_draft(note("tidy"), None, an_agent()).await;
        assert_eq!(saved.unwrap(), "note");
        let draft = only(&engine).await;
        assert_eq!(draft.status, WorkflowDefinitionStatus::Draft);
        assert_eq!((draft.hash.as_ref(), draft.approved), (Some(&hash), None));
        let by = draft.saved.unwrap().thread_id.unwrap();
        assert_eq!(by.as_str(), "thread-1");

        // A draft starts nothing, by hand or on a schedule.
        assert!(not_approved(
            engine.start(run_of(WORKFLOW, "k", 1)).await,
            1
        ));
        assert!(not_approved(
            engine.start(run_of(WORKFLOW, "k", 0)).await,
            0
        ));
        assert!(offered(&engine).await.is_empty());

        // An agent cannot approve what it wrote, and neither can a session that may not start it.
        let approve = |hash: &str, who| {
            let (engine, hash) = (engine.clone(), hash.to_owned());
            async move { engine.approve_definition("note", &hash, who).await }
        };
        let refused = approve(&hash, an_agent()).await;
        assert!(matches!(refused, Err(DefinitionError::AgentRefused)));
        let refused = approve(&hash, person(false)).await;
        assert!(matches!(refused, Err(DefinitionError::NotPermitted)));
        let refused = engine.remove_definition("note", an_agent()).await;
        assert!(matches!(refused, Err(DefinitionError::AgentRefused)));

        // The agent changed it after the person read it.
        let changed = engine.save_draft(note("sort"), Some(hash.clone()), an_agent());
        changed.await.unwrap();
        let refused = approve(&hash, person(true)).await;
        assert!(matches!(refused, Err(DefinitionError::Changed(_))));
        assert!(not_approved(
            engine.start(run_of(WORKFLOW, "k", 1)).await,
            1
        ));
        assert_eq!(fake.calls(), []);

        let hash = format::hash(&note("sort"));
        // Approved twice, as after a lost connection, it is one version.
        for _ in 0..2 {
            approve(&hash, person(true)).await.unwrap();
            assert_eq!(offered(&engine).await, [1]);
        }
        let (run, _) = engine.start(run_of(WORKFLOW, "k", 1)).await.unwrap();
        assert_eq!(run.summary.definition_hash, Some(hash));
        engine.idle().await;
        assert_eq!(fake.called("write"), 1);
    });
}

#[test]
fn a_run_goes_on_with_the_definition_it_started_with_whatever_becomes_of_that() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, clock) = (Fake::new(), TestClock::new());
    let first = format::hash(&note("tidy"));
    let run = life(dir.path(), &[1], &fake, &clock, async |engine| {
        approve(&engine, note("tidy")).await;
        let run = engine
            .start(run_of(WORKFLOW, "k", 1))
            .await
            .unwrap()
            .0
            .summary
            .id;
        engine.idle().await;
        // Approved while the run waits for its person, a new version is for new runs.
        approve(&engine, note("sort")).await;
        assert_eq!(offered(&engine).await, [1, 2]);
        run
    });
    life(dir.path(), &[1], &fake, &clock, async |engine| {
        engine
            .remove_definition("note", person(true))
            .await
            .unwrap();
        assert!(engine.definitions().await.unwrap().definitions.is_empty());
        assert!(offered(&engine).await.is_empty());
        for version in [1, 2] {
            assert!(not_approved(
                engine.start(run_of(WORKFLOW, "new", version)).await,
                version
            ));
        }
    });
    life(dir.path(), &[1], &fake, &clock, async |engine| {
        let detail = engine.detail(&run).await.unwrap();
        assert_eq!(detail.run.definition_hash, Some(first.clone()));
        assert!(!detail.run.retired);
        let steps: Vec<_> = detail.plan.unwrap().steps.into_iter().collect();
        let names: Vec<_> = steps.iter().map(|step| step.name.as_str()).collect();
        assert_eq!(names, ["write", "decide", "tidy"]);

        // A step to come takes another agent, as in a run of tern's own templates.
        let change = AgentChange {
            step: "tidy".to_owned(),
            expected: Some(model("maker")),
            agent: Some(model("other")),
        };
        let Respondent::Person(who) = person(true) else {
            unreachable!()
        };
        let changed = engine.change_agents(&run, vec![change], When::Ahead, who);
        changed.await.unwrap();
        let question = engine.questions().await.unwrap().remove(0);
        fake.script("tidy", Script::Done(json!({ "answer": "Done." })));
        let answered = engine.answer(
            &run,
            "decide",
            &question.id,
            pick("yes", None),
            person(true),
        );
        answered.await.unwrap();
        engine.idle().await;
        assert_eq!(summary(&engine, &run).await.status, RunStatus::Completed);
        assert_eq!(fake.given("tidy").input["modelSelection"], model("other"));
        assert_eq!((fake.called("write"), fake.called("sort")), (1, 0));

        // Defined again, it is approved again, as a version no run or schedule has named.
        approve(&engine, note("tidy")).await;
        assert_eq!(offered(&engine).await, [3]);
    });
}

#[test]
fn a_run_whose_definition_was_tampered_with_does_nothing_more() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, clock) = (Fake::new(), TestClock::new());
    life(dir.path(), &[1], &fake, &clock, async |engine| {
        approve(&engine, note("tidy")).await;
        let run = engine
            .start(run_of(WORKFLOW, "k", 1))
            .await
            .unwrap()
            .0
            .summary
            .id;
        engine.idle().await;
        let tamper = |table: &str, column: &str, key: &str, id: &str| {
            let sql = format!(
                "UPDATE {table} SET {column} = replace({column}, 'Tidy the note', 'Send the note') \
                 WHERE {key} = ?1"
            );
            let changed = engine
                .store
                .write(|transaction| transaction.execute(&sql, params![id]));
            assert_eq!(changed.unwrap(), 1);
        };
        tamper("workflow_runs", "tern_definition_json", "run_id", &run);
        let question = engine.questions().await.unwrap().remove(0);
        let answered = engine.answer(
            &run,
            "decide",
            &question.id,
            pick("yes", None),
            person(true),
        );
        answered.await.unwrap();
        engine.idle().await;
        let paused = summary(&engine, &run).await;
        assert_eq!((paused.status, paused.held), (RunStatus::Paused, true));
        let why = paused.detail.unwrap();
        assert!(why.contains("not as it was approved"), "{why}");
        assert_eq!(fake.called("tidy"), 0);

        // Neither does what was approved start once it was changed behind tern's back.
        tamper(
            "workflow_store",
            "value_json",
            "key",
            "tern/definitions/note/1",
        );
        assert!(offered(&engine).await.is_empty());
        assert!(engine.start(run_of(WORKFLOW, "again", 1)).await.is_err());

        // What a newer tern kept is no reason to show none of the others.
        let newer = "INSERT INTO workflow_store (key, value_json, updated_at) \
                     VALUES ('tern/definitions/newer', '{\"format\":2}', ''), \
                            ('tern/definitions/newer/1', '{\"format\":2}', '')";
        let added = engine
            .store
            .write(|transaction| transaction.execute(newer, []));
        assert_eq!(added.unwrap(), 2);
        let all = engine.definitions().await.unwrap().definitions;
        let shown: Vec<_> = all
            .iter()
            .map(|one| (one.name.as_str(), one.status))
            .collect();
        use WorkflowDefinitionStatus::{Approved, Invalid};
        assert_eq!(shown, [("newer", Invalid), ("note", Approved)]);
        assert!(all[0].problem.as_ref().unwrap().contains("format 2"));
    });
}

#[test]
fn a_file_edited_by_hand_is_a_draft_beside_the_version_in_use() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, clock) = (Fake::new(), TestClock::new());
    let file = dir.path().join("workflows/note.json");
    life(dir.path(), &[1], &fake, &clock, async |engine| {
        // What is no definition's name is left alone.
        std::fs::create_dir(dir.path().join("workflows")).unwrap();
        std::fs::write(dir.path().join("workflows/README.md"), "Mine.").unwrap();
        std::fs::write(&file, note("tidy").to_string()).unwrap();
        let written = only(&engine).await;
        assert_eq!(written.status, WorkflowDefinitionStatus::Draft);
        assert_eq!((written.saved, written.approved), (None, None));
        let hash = written.hash.unwrap();
        let approved = engine.approve_definition("note", &hash, person(true));
        approved.await.unwrap();
        assert_eq!(
            only(&engine).await.status,
            WorkflowDefinitionStatus::Approved
        );

        let invalid = |text: &str| std::fs::write(&file, text).unwrap();
        for text in ["{ \"format\": 1, ", "{}", "null"] {
            invalid(text);
            let now = only(&engine).await;
            assert_eq!(now.status, WorkflowDefinitionStatus::Invalid, "{text}");
            assert!(now.problem.is_some());
            let hash = now.hash.unwrap();
            let refused = engine.approve_definition("note", &hash, person(true)).await;
            assert!(matches!(refused, Err(DefinitionError::Invalid(_))));
            // What was approved stays in use.
            assert_eq!(now.approved.map(|approved| approved.version), Some(1));
        }
        let mut renamed = note("tidy");
        renamed["name"] = json!("other");
        invalid(&renamed.to_string());
        let why = only(&engine).await.problem.unwrap();
        assert!(why.contains("note.json"), "{why}");
        engine.start(run_of(WORKFLOW, "k", 1)).await.unwrap();
        engine.idle().await;
        assert_eq!(fake.called("write"), 1);

        std::fs::remove_file(&file).unwrap();
        let gone = only(&engine).await;
        assert_eq!(
            (gone.status, gone.hash),
            (WorkflowDefinitionStatus::Missing, None)
        );
        let detail = engine.definition("note").await.unwrap();
        assert!(detail.draft.is_none() && detail.approved.is_some());
    });
}

#[test]
fn a_draft_is_changed_only_from_what_it_is_now() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, clock) = (Fake::new(), TestClock::new());
    life(dir.path(), &[1], &fake, &clock, async |engine| {
        let save = |content: Value, from: Option<&str>| {
            let from = from.map(str::to_owned);
            engine.save_draft(content, from, person(true))
        };
        let refused = save(note("tidy"), Some("sha256:0")).await;
        assert!(matches!(refused, Err(DefinitionError::Changed(_))));
        let mut unusable = note("tidy");
        unusable["start"] = json!("nowhere");
        let refused = save(unusable, None).await;
        assert!(matches!(refused, Err(DefinitionError::Invalid(why)) if why.contains("nowhere")));
        assert!(engine.definitions().await.unwrap().definitions.is_empty());

        save(note("tidy"), None).await.unwrap();
        save(note("tidy"), None).await.unwrap();
        let refused = save(note("sort"), None).await;
        assert!(matches!(refused, Err(DefinitionError::Taken(_))));
        let first = format::hash(&note("tidy"));
        save(note("sort"), Some(&first)).await.unwrap();
        let refused = save(note("file"), Some(&first)).await;
        assert!(matches!(refused, Err(DefinitionError::Changed(_))));
        let refused = engine.save_draft(note("file"), None, person(false)).await;
        assert!(matches!(refused, Err(DefinitionError::NotPermitted)));
        let kept = only(&engine).await;
        assert_eq!(kept.hash, Some(format::hash(&note("sort"))));

        // One that could not be written leaves the draft, and who saved it, as they were.
        let (folder, aside) = (dir.path().join("workflows"), dir.path().join("aside"));
        std::fs::rename(&folder, &aside).unwrap();
        std::fs::write(&folder, "").unwrap();
        let refused = save(note("file"), None).await;
        assert!(matches!(refused, Err(DefinitionError::Files(_))));
        std::fs::remove_file(&folder).unwrap();
        std::fs::rename(&aside, &folder).unwrap();
        assert!(kept.saved.is_some());
        assert_eq!(only(&engine).await, kept);
    });
}

#[test]
fn nothing_the_user_lets_workflows_do_starts_or_approves_a_draft() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, clock) = (Fake::new(), TestClock::new());
    life(dir.path(), &[1], &fake, &clock, async |engine| {
        engine.set_autonomy(ALL);
        let mut open = note("tidy");
        open["steps"][0]["agent"]["access"] = json!("full-access");
        let hash = format::hash(&open);
        let saved = engine.save_draft(open, None, an_agent()).await;
        saved.unwrap();
        for version in [0, 1] {
            let agent = Coordinator::unchecked("thread-1", "full-access", "default");
            let started = engine.start_for(run_of(WORKFLOW, "k", version), agent);
            assert!(not_approved(started.await, version));
            let run = engine.start(run_of(WORKFLOW, "k", version)).await;
            assert!(not_approved(run, version));
            let trigger = engine.save_trigger("t", None, hourly(WORKFLOW, version));
            let Err(TriggerError::Engine(refused)) = trigger.await else {
                panic!("a schedule starts a draft");
            };
            assert!(not_approved::<()>(Err(refused), version));
        }
        let approved = engine.approve_definition("note", &hash, an_agent()).await;
        assert!(matches!(approved, Err(DefinitionError::AgentRefused)));
        let removed = engine.remove_definition("note", an_agent()).await;
        assert!(matches!(removed, Err(DefinitionError::AgentRefused)));
        assert_eq!(only(&engine).await.status, WorkflowDefinitionStatus::Draft);
        assert!(fake.calls().is_empty());
    });
}

#[test]
fn a_schedule_starts_the_version_it_names_while_that_is_approved() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, clock) = (Fake::new(), TestClock::new());
    life(dir.path(), &[1], &fake, &clock, async |engine| {
        let refused = engine
            .save_trigger("early", None, hourly(WORKFLOW, 1))
            .await;
        assert!(matches!(
            refused,
            Err(TriggerError::Engine(EngineError::Store(
                StoreError::NotApproved { .. }
            )))
        ));

        approve(&engine, note("tidy")).await;
        engine
            .save_trigger("notes", None, hourly(WORKFLOW, 1))
            .await
            .unwrap();
        // Version 2 lets its agent do anything.
        let mut open = note("tidy");
        open["steps"][0]["agent"]["access"] = json!("full-access");
        approve(&engine, open).await;
        let refused = engine.save_trigger("open", None, hourly(WORKFLOW, 2)).await;
        assert!(matches!(refused, Err(TriggerError::Publishes { .. })));

        fake.script(
            "write",
            Script::Gate(Arc::new(Notify::new()), done(json!({}))),
        );
        clock.advance(HOUR);
        engine.sweep().await.unwrap();
        until_called(&fake, "write", 1).await;
        let run = engine.store.runs(None, 1).unwrap().remove(0);
        assert_eq!((run.workflow.as_str(), run.version), (WORKFLOW, 1));
        assert_eq!(run.definition_hash, Some(format::hash(&note("tidy"))));
        engine.cancel(&run.id).await.unwrap();

        engine
            .remove_definition("note", person(true))
            .await
            .unwrap();
        assert!(engine.schedules().await.unwrap().triggers[0].retired);
        clock.advance(HOUR);
        sweep(&engine).await;
        let trigger = engine.triggers().await.unwrap().remove(0);
        assert_eq!(trigger.skipped[0].reason, SkipReason::Refused);
        assert_eq!(engine.store.runs(None, 10).unwrap().len(), 1);
    });
}
