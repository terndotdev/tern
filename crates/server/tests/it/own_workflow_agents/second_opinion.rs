//! tern's Second opinion template, asked for as a client asks and answered by three fake models
//! whose words differ: what each agent is told, what waits for what, and what a failure, a restart
//! and each way to decide leave behind.

use serde_json::value::to_raw_value;
use tern_server_scheduled::workflows::questions::{Person, Question};
use tern_server_scheduled::workflows::requests;
use tern_server_scheduled::workflows::templates::second_opinion::{
    COMPARE, DECIDE, FIRST, FIRST_ANSWER, NONE, SECOND, SECOND_ANSWER, SYNTHESIS, WORKFLOW,
};

use super::*;

const ASKED: &str = "Which cache should the thread list use?";
const FIRST_WORDS: &str = "An LRU map, since the list is bounded.";
const SECOND_WORDS: &str = "No cache, since SQLite is fast enough.";
const COMPARED: &str = "Both keep the list bounded. They differ on whether to cache at all.";

/// The two answers come from two accounts of one provider, and the project's model compares them.
fn settings() -> Value {
    json!({ "providerInstances": { "work": { "driver": "codex", "enabled": true } } })
}

fn first_model() -> Value {
    model("codex", "gpt-5.4")
}

fn second_model() -> Value {
    model("work", "gpt-5.4")
}

fn project_model() -> Value {
    json!({
        "instanceId": "codex", "model": "gpt-5.5",
        "options": [{ "id": "reasoningEffort", "value": "high" }],
    })
}

fn given() -> Value {
    json!({
        "project": "p", "question": ASKED,
        "firstModel": first_model(), "secondModel": second_model(),
    })
}

impl Server {
    /// What the server answers a client that calls the workflow `method`.
    async fn asked(&self, method: &str, payload: Value) -> TestResult<Result<Value, Value>> {
        let payload = to_raw_value(&payload)?;
        let who = Person {
            session_id: "session".to_owned(),
            label: "Desk".to_owned(),
            may_start: true,
        };
        let method = format!("workflows.{method}");
        let (engine, threads) = (&self.engine, &self.own.threads);
        let worktrees = &self.worktrees;
        match requests::call(engine, threads, worktrees, &method, Some(&payload), who).await {
            Answer::Exit(answer) => Ok(answer),
            Answer::Defect(defect) => Err(defect.into()),
        }
    }

    /// Has the project compare on [`project_model`], and starts a run that names no model for it.
    async fn second_opinion(&self) -> TestResult<String> {
        let defaults = json!({
            "type": "project.updateThreadDefaults", "commandId": "defaults", "projectId": "p",
            "defaults": { "defaultModelSelection": project_model() },
        });
        let changed = self.own.projects.mutate(&defaults).await;
        changed.map_err(|error| error.to_string())?;
        let start = json!({
            "workflow": WORKFLOW, "version": 1, "input": given(), "idempotencyKey": "one",
            "title": "Cache",
        });
        let started = self.asked("start", start).await?;
        let started = started.map_err(|refusal| refusal.to_string())?;
        Ok(started["runId"].as_str().ok_or("no run id")?.to_owned())
    }

    /// The turns of the first and the second answer, whichever starts first.
    async fn answers(&mut self) -> TestResult<(Turn, Turn)> {
        let (one, other) = (self.turn().await?, self.turn().await?);
        Ok(match one.input["modelSelection"] == first_model() {
            true => (one, other),
            false => (other, one),
        })
    }

    async fn step_is(&self, run: &str, name: &str, status: StepStatus) -> TestResult {
        self.until(&format!("{name} being {status:?}"), |server| {
            Ok((server.step(run, name)?.status == status).then_some(()))
        })
        .await
    }

    /// The run's question, once it waits on that.
    async fn question(&self, run: &str) -> TestResult<Question> {
        self.until("the question being asked", |server| {
            Ok(server.engine.store().question(run, DECIDE)?)
        })
        .await
    }

    async fn decided(&self, question: &Question, choice: &str, reason: &str) -> TestResult {
        let answer = json!({
            "runId": question.run_id, "name": question.step, "questionId": question.id,
            "choice": choice, "reason": reason,
        });
        let decided = self.asked("answer", answer).await?;
        decided.map_err(|refusal| refusal.to_string())?;
        Ok(())
    }
}

fn prompt(turn: &Turn) -> TestResult<String> {
    let text = turn.input["message"]["text"].as_str();
    Ok(text.ok_or("the turn has no prompt")?.to_owned())
}

/// Each agent is held to reading, in the project's own folder.
fn only_reads(turn: &Turn, root: &Path) -> TestResult {
    let policy = &turn.input["runtimePolicy"];
    assert_eq!(policy["runtimeMode"], "approval-required");
    assert_eq!(policy["interactionMode"], "default");
    let cwd = policy["cwd"].as_str().ok_or("the turn has no folder")?;
    let folder = root.join("project").canonicalize()?;
    assert_eq!(Path::new(cwd).canonicalize()?, folder);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn two_models_answer_apart_and_a_third_compares_what_both_said() -> TestResult {
    let dir = tempfile::tempdir()?;
    let mut server = Server::start(dir.path(), settings()).await?;
    let run = server.second_opinion().await?;

    let (first, second) = server.answers().await?;
    assert_eq!(second.input["modelSelection"], second_model());
    assert_ne!(first.thread, second.thread);
    let asked = prompt(&first)?;
    assert!(asked.contains(ASKED), "{asked}");
    assert_eq!(prompt(&second)?, asked);
    only_reads(&first, dir.path())?;
    only_reads(&second, dir.path())?;

    // The comparison waits, however long the other answer takes.
    second.answer(SECOND_WORDS).await?;
    server
        .step_is(&run, SECOND_ANSWER, StepStatus::Completed)
        .await?;
    server.engine.sweep().await?;
    assert!(server.turns.try_recv().is_err());
    assert!(server.step(&run, COMPARE).is_err());
    first.answer(FIRST_WORDS).await?;

    let compare = server.turn().await?;
    assert_eq!(compare.input["modelSelection"], project_model());
    only_reads(&compare, dir.path())?;
    let told = prompt(&compare)?;
    // The first answer stays the first, though it came last.
    let quoted = format!(
        "<question>\n{ASKED}\n</question>\n\n<first_answer>\n{FIRST_WORDS}\n</first_answer>\n\n\
         <second_answer>\n{SECOND_WORDS}\n</second_answer>"
    );
    assert!(told.ends_with(&quoted), "{told}");
    for part in [
        "Agreements",
        "Disagreements",
        "Supporting evidence",
        "Unresolved assumptions",
        "Synthesis",
    ] {
        assert!(told.contains(part), "{part}: {told}");
    }
    assert!(!told.contains("gpt-5.4"), "{told}");
    compare.answer(COMPARED).await?;

    let question = server.question(&run).await?;
    let choices: Vec<_> = question
        .choices
        .iter()
        .map(|choice| choice.value.as_str())
        .collect();
    assert_eq!(choices, [FIRST, SECOND, SYNTHESIS, NONE]);
    assert_eq!(question.text.as_deref(), Some(ASKED));
    // Each answer stays readable on its own, in the thread the question leads to.
    let said = [
        (FIRST_ANSWER, FIRST_WORDS),
        (SECOND_ANSWER, SECOND_WORDS),
        (COMPARE, COMPARED),
    ];
    assert_eq!(question.references.len(), said.len());
    for (reference, (step, words)) in question.references.iter().zip(said) {
        assert_eq!(reference.step, step);
        let output = server.output(&run, step)?;
        assert_eq!(output["answer"], words);
        let thread = reference.thread.as_ref().ok_or("no thread to read")?;
        assert_eq!(output["threadId"], thread.thread_id);
    }

    server
        .decided(&question, SYNTHESIS, "Cache later, if it is slow.")
        .await?;
    let ended = server.run_is(&run, RunStatus::Completed).await?;
    // What it ran on and what came of it stay with the run.
    assert_eq!((ended.summary.version, &*ended.summary.title), (1, "Cache"));
    let mut kept = given();
    kept["comparisonModel"] = project_model();
    assert_eq!(ended.input, kept);
    let result = ended.summary.result.ok_or("the run produced nothing")?;
    assert_eq!(result["choice"], SYNTHESIS);
    assert_eq!(result["reason"], "Cache later, if it is slow.");
    assert_eq!(result["by"]["label"], "Desk");
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn an_answer_that_failed_is_asked_for_again_beside_the_one_that_came() -> TestResult {
    let dir = tempfile::tempdir()?;
    let mut server = Server::start(dir.path(), settings()).await?;
    let run = server.second_opinion().await?;
    let (first, second) = server.answers().await?;
    let failed = second.thread.clone();
    let overloaded = json!({ "class": "provider_error", "message": "Overloaded", "code": null, "retryable": true });
    second.fail(overloaded).await?;
    let detail = server.held(&run).await?;
    assert!(
        detail.contains("Step second-answer failed: Overloaded."),
        "{detail}"
    );
    // The other answer is not lost to it.
    first.answer(FIRST_WORDS).await?;
    server
        .step_is(&run, FIRST_ANSWER, StepStatus::Completed)
        .await?;
    assert!(server.turns.try_recv().is_err());

    let resumed = server.asked("resume", json!({ "runId": run })).await?;
    assert_eq!(resumed, Ok(json!({ "resumed": true })));
    let again = server.turn().await?;
    assert_eq!(again.thread, failed);
    assert!(!prompt(&again)?.contains(FIRST_WORDS));
    again.answer(SECOND_WORDS).await?;
    let told = prompt(&server.turn().await?)?;
    assert!(told.contains(FIRST_WORDS) && told.contains(SECOND_WORDS));
    assert_eq!(server.step(&run, FIRST_ANSWER)?.attempts, 1);
    assert_eq!(server.step(&run, SECOND_ANSWER)?.attempts, 2);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restart_keeps_the_decision_open_and_none_changes_nothing_else() -> TestResult {
    let dir = tempfile::tempdir()?;
    let mut server = Server::start(dir.path(), settings()).await?;
    let run = server.second_opinion().await?;
    let (first, second) = server.answers().await?;
    first.answer(FIRST_WORDS).await?;
    second.answer(SECOND_WORDS).await?;
    server.turn().await?.answer(COMPARED).await?;
    let open = server.question(&run).await?;
    let base = server.killed(dir.path())?;

    let mut server = Server::restarted(dir.path(), &base).await?;
    server.engine.sweep().await?;
    // The same asking waits, and nothing that was done is done again.
    assert_eq!(server.question(&run).await?, open);
    server.decided(&open, NONE, "Neither fits.").await?;
    let ended = server.run_is(&run, RunStatus::Completed).await?;
    let result = ended.summary.result.ok_or("the run produced nothing")?;
    assert_eq!(
        (&result["choice"], &result["reason"]),
        (&json!(NONE), &json!("Neither fits."))
    );
    let detail = ended.summary.detail.as_deref();
    assert_eq!(detail, Some("None of the answers was chosen."));

    assert!(server.turns.try_recv().is_err());
    assert_eq!(server.thread_count()?, 3);
    for step in server.engine.store().steps(&run)? {
        assert_eq!(step.attempts, 1, "{}", step.name);
    }
    assert!(server.engine.store().worktrees(&run)?.is_empty());
    assert_eq!(std::fs::read_dir(dir.path().join("project"))?.count(), 0);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_question_withdrawn_unanswered_stops_the_run() -> TestResult {
    let dir = tempfile::tempdir()?;
    let mut server = Server::start(dir.path(), settings()).await?;
    let run = server.second_opinion().await?;
    let (first, second) = server.answers().await?;
    first.answer(FIRST_WORDS).await?;
    second.answer(SECOND_WORDS).await?;
    server.turn().await?.answer(COMPARED).await?;
    let open = server.question(&run).await?;
    let withdraw = json!({ "runId": run, "name": DECIDE, "questionId": open.id });
    let withdrawn = server.asked("withdraw", withdraw).await?;
    assert!(withdrawn.is_ok(), "{withdrawn:?}");
    let ended = server.run_is(&run, RunStatus::Stopped).await?;
    let result = ended.summary.result.ok_or("the run produced nothing")?;
    assert_eq!(result.get("choice"), None);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_comparison_without_a_model_takes_the_projects_or_asks_for_one() -> TestResult {
    let dir = tempfile::tempdir()?;
    let server = Server::start(dir.path(), settings()).await?;
    let plan = |input: Value| {
        server.asked(
            "plan",
            json!({ "workflow": WORKFLOW, "version": 1, "input": input }),
        )
    };
    let compares_on = |plan: Result<Value, Value>| -> TestResult<Value> {
        let plan = plan.map_err(|refusal| refusal.to_string())?;
        let steps = plan["steps"].as_array().ok_or("no steps")?;
        let agents = steps.iter().filter(|step| step["kind"] == "agent");
        // What a client counts the calls by before it starts one.
        assert_eq!(agents.count(), 3);
        assert_eq!(plan["start"], json!([FIRST_ANSWER, SECOND_ANSWER]));
        let compare = steps.iter().find(|step| step["name"] == COMPARE);
        Ok(compare.ok_or("no comparison")?["modelSelection"].clone())
    };

    let refused = plan(given()).await?.err().ok_or("it had a model")?;
    assert_eq!(refused["reason"], "invalid");
    let message = refused["message"].as_str().unwrap_or_default();
    assert!(message.contains("The project Project has no model of its own"));

    // What a start names wins over the project's, and the project's over every project's.
    let mut every = settings();
    every["defaultModelSelection"] = model("codex", "gpt-5.3");
    std::fs::write(server.own.settings.path(), every.to_string())?;
    server.own.settings.reload();
    assert_eq!(
        compares_on(plan(given()).await?)?,
        model("codex", "gpt-5.3")
    );
    let defaults = json!({
        "type": "project.updateThreadDefaults", "commandId": "defaults", "projectId": "p",
        "defaults": { "defaultModelSelection": project_model() },
    });
    let changed = server.own.projects.mutate(&defaults).await;
    changed.map_err(|error| error.to_string())?;
    assert_eq!(compares_on(plan(given()).await?)?, project_model());
    let mut named = given();
    named["comparisonModel"] = second_model();
    assert_eq!(compares_on(plan(named).await?)?, second_model());

    // One this server cannot run is refused before any agent starts.
    let gone = json!({
        "type": "project.updateThreadDefaults", "commandId": "gone", "projectId": "p",
        "defaults": { "defaultModelSelection": model("gone", "gpt-5.4") },
    });
    let changed = server.own.projects.mutate(&gone).await;
    changed.map_err(|error| error.to_string())?;
    let refused = plan(given()).await?.err().ok_or("it could run")?;
    assert_eq!(refused["reason"], "not_found");
    let message = refused["message"].as_str().unwrap_or_default();
    assert!(message.contains("which the input comparisonModel names"));
    Ok(())
}
