//! A workflow's agent steps in threads of their own, on an in-process provider: the threads they
//! link to, the failures that pause a run, stopping one step's turn, and what a restart leaves.
//! `worktrees` has the steps that work in worktrees of their run's own, and `second_opinion`,
//! `implement_review` and `compare_implementations` tern's templates of those names.
//! `changed_agents` has the steps a person gives another agent, `returns` those whose agent returns
//! data beside its words, `fan_out` those that work through a list one agent returned, and
//! `background_work` those whose agent waits for work it left running.

mod background_work;
mod changed_agents;
mod compare_implementations;
mod fan_out;
mod implement_review;
mod returns;
mod second_opinion;
mod worktrees;

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use rusqlite::{Connection, OpenFlags, OptionalExtension};
use serde_json::value::to_raw_value;
use serde_json::{Value, json};
use tern_server::own::Own;
use tern_server::own::environment::environment_id;
use tern_server::own::turns::recovery::Trigger;
use tern_server_scheduled::workflows::agent::{AgentStep, AgentSteps, EnvironmentId};
use tern_server_scheduled::workflows::builtin::BuiltinSteps;
use tern_server_scheduled::workflows::engine::{Engine, Template, Templates};
use tern_server_scheduled::workflows::plan::{Plan, Source, Target, Transition};
use tern_server_scheduled::workflows::questions::{Person, Question};
use tern_server_scheduled::workflows::requests;
use tern_server_scheduled::workflows::store::WorkflowStore;
use tern_server_scheduled::workflows::templates;
use tern_server_scheduled::workflows::workspace::Workspaces;
use tern_server_scheduled::workflows::{
    NewRun, Outcome, Run, RunStatus, Step, StepKind, StepStatus, StepThread,
};
use tern_server_threads::threads::Answer;
use tern_server_threads::threads::launch::{Launch, Strategy};
use tern_server_threads::turns::intake::{Create, Message, WorkflowOrigin};
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::sync::{mpsc, oneshot};

use crate::common::fake_provider::{self, Turn};
use crate::common::{PATIENCE, TestResult, scratch_tools};

const WORKFLOW: &str = "review";

/// A review, and, when the run asks for one, a check of what it answered.
fn plan(input: &Value) -> Result<Plan, String> {
    let ask = |id: &str, prompt: Source| {
        AgentStep {
            project_id: Source::Value(json!("p")),
            model_selection: Source::input(&format!("/{id}")),
            runtime_mode: Source::Value(input.get("mode").cloned().unwrap_or(json!("full-access"))),
            interaction_mode: Source::Value(json!("default")),
            prompt,
            timeout_minutes: input
                .get("minutes")
                .map(|minutes| Source::Value(minutes.clone())),
            worktree: None,
        }
        .plan(id)
    };
    let review = ask("review", Source::Value(json!("Review the change.")));
    let steps = if input.get("check").is_some() {
        vec![
            review.then(Transition::To(Target::step("check"))),
            ask("check", Source::output("review", "/answer")).after("review"),
        ]
    } else {
        vec![review]
    };
    Ok(Plan::new(Target::step("review"), steps))
}

fn model(instance: &str, model: &str) -> Value {
    json!({ "instanceId": instance, "model": model })
}

/// A server with its workflows, whose turns the test ends one by one.
struct Server {
    own: Arc<Own>,
    engine: Arc<Engine>,
    worktrees: Arc<Workspaces>,
    turns: UnboundedReceiver<Turn>,
    /// The times of the steps' agents, which run out only when a test says so.
    limits: UnboundedReceiver<Limit>,
}

/// How long a step's agent may take, and what ends that time.
type Limit = (Duration, oneshot::Sender<()>);

impl Server {
    fn open(root: &Path, base: &Path) -> TestResult<Self> {
        Self::open_on(root, base, fake_provider::controlled)
    }

    /// The server on the provider that `attach` runs its turns on, which returns the turns the
    /// test ends itself.
    fn open_on(
        root: &Path,
        base: &Path,
        attach: impl FnOnce(&Own) -> UnboundedReceiver<Turn>,
    ) -> TestResult<Self> {
        let own = Own::open_with(base, base, scratch_tools(&root.join("home")))?;
        let state = base.join("userdata");
        let environment = move || environment_id(&state).map_err(|error| error.to_string());
        let turns = attach(&own);
        Self::with_steps(own, Arc::new(environment), turns)
    }

    fn with_steps(
        own: Arc<Own>,
        environment: EnvironmentId,
        turns: UnboundedReceiver<Turn>,
    ) -> TestResult<Self> {
        let store = WorkflowStore::new(own.db.clone());
        let worktrees = Workspaces::new(own.threads.clone(), store.clone());
        let steps = AgentSteps::new(
            own.threads.clone(),
            store.clone(),
            worktrees.clone(),
            environment,
            Arc::new(BuiltinSteps::new(worktrees.clone(), own.vcs.clone())),
        );
        let (started, limits) = mpsc::unbounded_channel();
        let steps = steps.with_timer(Arc::new(move |limit| {
            let (end, ended) = oneshot::channel();
            let _ = started.send((limit, end));
            Box::pin(async move {
                if ended.await.is_err() {
                    std::future::pending().await
                }
            })
        }));
        let template = |workflow, plan: fn(&Value) -> Result<Plan, String>| {
            Template::new(workflow, 1, &[], plan)
        };
        let mut templates = templates::builtin();
        templates.push(template(WORKFLOW, plan));
        templates.push(template(worktrees::WORKFLOW, worktrees::plan));
        templates.extend([returns::template()?, fan_out::template()?]);
        Ok(Self {
            engine: Engine::new(store, Templates::new(templates), Arc::new(steps)),
            worktrees,
            own,
            turns,
            limits,
        })
    }

    /// A new server with project `p`, and its workflows on.
    async fn start(root: &Path, settings: Value) -> TestResult<Self> {
        let server = Self::off(root, settings).await?;
        server.engine.set_enabled(true);
        Ok(server)
    }

    /// A new server with project `p`, whose workflows were never on, so nothing looks at a run
    /// the test records by hand.
    async fn off(root: &Path, settings: Value) -> TestResult<Self> {
        let base = folders(root, settings)?;
        Self::open(root, &base)?.with_project(root).await
    }

    async fn with_project(self, root: &Path) -> TestResult<Self> {
        let project = json!({
            "type": "project.create", "commandId": "project", "projectId": "p",
            "title": "Project", "workspaceRoot": root.join("project"),
        });
        self.own
            .projects
            .mutate(&project)
            .await
            .map_err(|error| error.to_string())?;
        Ok(self)
    }

    /// The server that starts again on what this one had written when it was killed: a copy of
    /// its folder as it stands. Its workflows are off until the test turns them on.
    fn killed(&self, root: &Path) -> TestResult<PathBuf> {
        let base = root.join("own-again");
        let userdata = base.join("userdata");
        std::fs::create_dir_all(&userdata)?;
        let from = root.join("own/userdata");
        for file in ["settings.json", "environment-id"] {
            if from.join(file).exists() {
                std::fs::copy(from.join(file), userdata.join(file))?;
            }
        }
        let copy = userdata.join(self.own.db.path().file_name().ok_or("no database file")?);
        read_only(self.own.db.path())?.execute(
            "VACUUM INTO ?1",
            [copy.to_str().ok_or("the copy's path is not UTF-8")?],
        )?;
        Ok(base)
    }

    async fn restarted(root: &Path, base: &Path) -> TestResult<Self> {
        Ok(Self::open(root, base)?.recovered().await)
    }

    /// The server once it has gone on with what a restart left, with its workflows on.
    async fn recovered(self) -> Self {
        self.own.recover(Trigger::Startup).await;
        self.engine.run();
        self.engine.set_enabled(true);
        self
    }

    async fn run(&self, input: Value) -> TestResult<String> {
        self.run_of(WORKFLOW, input).await
    }

    async fn run_of(&self, workflow: &str, input: Value) -> TestResult<String> {
        let (run, _) = self
            .engine
            .start(NewRun {
                workflow: workflow.to_owned(),
                version: 1,
                idempotency_key: "one".to_owned(),
                title: "Second opinion".to_owned(),
                input,
                subject: None,
            })
            .await?;
        Ok(run.summary.id)
    }

    /// Ends the time of the step under way, which may take ten minutes.
    async fn time_is_up(&mut self) -> TestResult {
        let started = tokio::time::timeout(PATIENCE, self.limits.recv()).await?;
        let (limit, end) = started.ok_or("the server has no steps")?;
        assert_eq!(limit, Duration::from_secs(600));
        end.send(())
            .map_err(|()| "the step ended before its time".into())
    }

    async fn turn(&mut self) -> TestResult<Turn> {
        if let Ok(turn) = tokio::time::timeout(PATIENCE, self.turns.recv()).await {
            return turn.ok_or_else(|| "the fake provider is gone".into());
        }
        // A run that paused starts no turn, and says why.
        let runs = self.engine.store().unfinished()?.into_iter();
        let runs: Vec<_> = runs
            .map(|run| (run.summary.status, run.summary.detail))
            .collect();
        Err(format!("no turn started: {runs:?}").into())
    }

    /// Waits until the database holds what `read` looks for.
    async fn until<T>(
        &self,
        what: &str,
        read: impl Fn(&Self) -> TestResult<Option<T>>,
    ) -> TestResult<T> {
        let mut changes = self.own.db.changes();
        tokio::time::timeout(PATIENCE, async {
            loop {
                changes.borrow_and_update();
                if let Some(found) = read(self)? {
                    return Ok(found);
                }
                changes.changed().await?;
            }
        })
        .await
        .map_err(|_| format!("{what} did not happen"))?
    }

    async fn run_is(&self, run: &str, status: RunStatus) -> TestResult<Run> {
        self.until(&format!("{run} being {status:?}"), |server| {
            let found = server.engine.store().run(run)?.ok_or("no such run")?;
            Ok((found.summary.status == status).then_some(found))
        })
        .await
    }

    /// The detail of a run that waits for a person.
    async fn held(&self, run: &str) -> TestResult<String> {
        let run = self.run_is(run, RunStatus::Paused).await?;
        assert!(run.summary.held, "nothing resumes a failed agent step");
        Ok(run.summary.detail.unwrap_or_default())
    }

    fn step(&self, run: &str, name: &str) -> TestResult<Step> {
        self.engine
            .store()
            .steps(run)?
            .into_iter()
            .find(|step| step.name == name)
            .ok_or_else(|| format!("{name} was not started").into())
    }

    fn output(&self, run: &str, name: &str) -> TestResult<Value> {
        self.engine
            .store()
            .checkpoints(run)?
            .into_iter()
            .find_map(|(step, checkpoint)| (step == name).then_some(checkpoint.output))
            .ok_or_else(|| format!("{name} has not completed").into())
    }

    fn runs(&self, thread: &str) -> TestResult<Vec<(String, String)>> {
        let runs = read_only(self.own.db.path())?
            .prepare(
                "SELECT json_extract(payload_json, '$.userMessageId'), status \
                 FROM orchestration_v2_projection_runs WHERE thread_id = ?1 ORDER BY ordinal",
            )?
            .query_map([thread], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<Result<_, _>>()?;
        Ok(runs)
    }

    async fn runs_are(&self, thread: &str, statuses: &[&str]) -> TestResult {
        self.until(&format!("{thread} having runs {statuses:?}"), |server| {
            let runs = server.runs(thread)?;
            let found: Vec<&str> = runs.iter().map(|(_, status)| status.as_str()).collect();
            Ok((found == statuses).then_some(()))
        })
        .await
    }

    /// Waits until the thread's provider has the prompt of its running turn, as recorded: a turn
    /// cut before that is asked for again after a restart, and one cut later is continued.
    async fn begun(&self, thread: &str) -> TestResult {
        self.until(&format!("{thread} having a turn under way"), |server| {
            let begun: bool = read_only(server.own.db.path())?.query_row(
                "SELECT EXISTS (SELECT 1 FROM orchestration_v2_projection_runs AS run \
                 JOIN orchestration_v2_projection_provider_turns AS turn \
                   ON turn.run_attempt_id = json_extract(run.payload_json, '$.activeAttemptId') \
                 WHERE run.thread_id = ?1 AND run.status = 'running')",
                [thread],
                |row| row.get(0),
            )?;
            Ok(begun.then_some(()))
        })
        .await
    }

    fn thread(&self, id: &str) -> TestResult<Option<Value>> {
        let payload: Option<String> = read_only(self.own.db.path())?
            .query_row(
                "SELECT payload_json FROM orchestration_v2_projection_threads WHERE thread_id = ?1",
                [id],
                |row| row.get(0),
            )
            .optional()?;
        Ok(payload
            .map(|text| serde_json::from_str(&text))
            .transpose()?)
    }

    fn thread_count(&self) -> TestResult<i64> {
        Ok(read_only(self.own.db.path())?.query_row(
            "SELECT COUNT(*) FROM orchestration_v2_projection_threads",
            [],
            |row| row.get(0),
        )?)
    }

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

    /// The run's question `step`, once it waits on that.
    async fn question(&self, run: &str, step: &str) -> TestResult<Question> {
        self.until(&format!("the question {step} being asked"), |server| {
            Ok(server.engine.store().question(run, step)?)
        })
        .await
    }

    /// What the server answers a person who picks `choice`.
    async fn picked(
        &self,
        question: &Question,
        choice: &str,
        reason: &str,
    ) -> TestResult<Result<Value, Value>> {
        let answer = json!({
            "runId": question.run_id, "name": question.step, "questionId": question.id,
            "choice": choice, "reason": reason,
        });
        self.asked("answer", answer).await
    }

    async fn decided(&self, question: &Question, choice: &str, reason: &str) -> TestResult {
        let decided = self.picked(question, choice, reason).await?;
        decided.map_err(|refusal| refusal.to_string())?;
        Ok(())
    }

    /// A command a person sends from a client.
    async fn client(&self, command: Value) -> Answer {
        self.own.threads.dispatch_from_client(&command).await
    }

    async fn person_asks(&self, thread: &str, message: &str) {
        accepted(
            &self
                .client(json!({
                    "type": "message.dispatch", "commandId": format!("c-{message}"),
                    "threadId": thread, "messageId": message, "text": "And the tests?",
                    "attachments": [], "createdBy": "user", "creationSource": "web",
                    "dispatchMode": { "type": "start_immediately" }, "deliveryIntent": "auto",
                }))
                .await,
        );
    }
}

/// The folders of a new server and its project in `root`, with `settings`; the server's own.
fn folders(root: &Path, settings: Value) -> TestResult<PathBuf> {
    let base = root.join("own");
    std::fs::create_dir_all(root.join("home"))?;
    std::fs::create_dir_all(root.join("project"))?;
    std::fs::create_dir_all(base.join("userdata"))?;
    std::fs::write(base.join("userdata/settings.json"), settings.to_string())?;
    Ok(base)
}

fn prompt(turn: &Turn) -> TestResult<String> {
    let text = turn.input["message"]["text"].as_str();
    Ok(text.ok_or("the turn has no prompt")?.to_owned())
}

fn read_only(path: &Path) -> rusqlite::Result<Connection> {
    Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
}

fn accepted(answer: &Answer) {
    assert!(matches!(answer, Answer::Exit(Ok(_))), "{answer:?}");
}

fn linked(step: &Step) -> TestResult<StepThread> {
    step.thread
        .clone()
        .ok_or_else(|| "the step links to no thread".into())
}

#[tokio::test(flavor = "multi_thread")]
async fn steps_answer_in_linked_threads_on_the_models_they_name() -> TestResult {
    let dir = tempfile::tempdir()?;
    let settings =
        json!({ "providerInstances": { "work": { "driver": "codex", "enabled": true } } });
    let mut server = Server::start(dir.path(), settings).await?;
    let run = server
        .run(json!({ "review": model("codex", "gpt-5.4"), "check": model("work", "gpt-5.5") }))
        .await?;

    let review = server.turn().await?;
    // The step names its thread and turn before the agent starts.
    let step = server.step(&run, "review")?;
    let thread = linked(&step)?;
    assert_eq!(step.status, StepStatus::Running);
    assert_eq!(thread.thread_id, review.thread);
    assert_eq!(thread.environment_id, None);
    assert_eq!(review.input["message"]["text"], "Review the change.");
    assert_eq!(review.input["modelSelection"], model("codex", "gpt-5.4"));
    review.answer("The change drops a lock.").await?;

    // The next step reads the answer, on another provider's model and in a thread of its own.
    let check = server.turn().await?;
    assert_eq!(check.input["message"]["text"], "The change drops a lock.");
    assert_eq!(check.input["modelSelection"], model("work", "gpt-5.5"));
    assert_ne!(check.thread, thread.thread_id);
    let checked = check.thread.clone();
    check.answer("It does.").await?;
    server.run_is(&run, RunStatus::Completed).await?;

    let output = server.output(&run, "check")?;
    assert_eq!(output["answer"], "It does.");
    assert_eq!(output["threadId"], checked);
    assert_eq!(
        (&output["instanceId"], &output["model"]),
        (&json!("work"), &json!("gpt-5.5"))
    );
    assert_eq!(
        server.step(&run, "check")?.said.as_deref(),
        Some("It does.")
    );

    // Each thread says which step it is for, and lists leave it out.
    let environment = environment_id(&dir.path().join("own/userdata"))?;
    for (id, step) in [(thread.thread_id, "review"), (checked, "check")] {
        let thread = server.thread(&id)?.ok_or("a step's thread is gone")?;
        assert_eq!(
            thread["workflowRun"],
            json!({
                "environmentId": environment, "runId": run, "workflow": WORKFLOW, "step": step,
            })
        );
        assert_eq!(thread["lineage"]["workflowStep"], true);
        assert_eq!(thread["title"], format!("Second opinion: {step}"));
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_client_cannot_pass_a_thread_off_as_a_workflow_step() -> TestResult {
    let dir = tempfile::tempdir()?;
    let server = Server::start(dir.path(), json!({})).await?;
    let origin = json!({
        "environmentId": "env", "runId": "run", "workflow": WORKFLOW, "step": "review",
    });
    let mut create = crate::common::replay::create_thread("created", "default");
    create["projectId"] = json!("p");
    create["modelSelection"] = fake_provider::selection();
    create["workflowRun"] = origin.clone();
    accepted(&server.client(create.clone()).await);
    // The origin is left out before the command is read, and refused when it is not.
    create["commandId"] = json!("again");
    create["threadId"] = json!("refused");
    let refused = server.own.threads.dispatch(&create).await;
    assert!(matches!(refused, Answer::Exit(Err(_))), "{refused:?}");

    let mut launch = json!({
        "commandId": "launch", "threadId": "launched", "projectId": "p", "title": "Forged",
        "modelSelection": fake_provider::selection(), "runtimeMode": "full-access",
        "interactionMode": "default", "workspaceStrategy": { "type": "root" },
        "workflowRun": origin, "lineage": { "workflowStep": true },
    });
    accepted(&server.own.threads.launch(&launch).await);
    for id in ["created", "launched"] {
        let thread = server.thread(id)?.ok_or("the client's thread is missing")?;
        assert_eq!(thread.get("workflowRun"), None, "{id}");
        assert_eq!(thread["lineage"].get("workflowStep"), None, "{id}");
    }
    launch["commandId"] = json!("agent");
    launch["threadId"] = json!("refused");
    launch["createdBy"] = json!("agent");
    launch["creationSource"] = json!("mcp");
    let refused = server.own.threads.launch_agent(&launch).await;
    assert!(matches!(refused, Answer::Exit(Err(_))), "{refused:?}");
    assert_eq!(server.thread("refused")?, None);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_missing_provider_pauses_the_run_before_any_thread() -> TestResult {
    let dir = tempfile::tempdir()?;
    let mut server = Server::start(dir.path(), json!({})).await?;
    let run = server
        .run(json!({ "review": model("gone", "gpt-5.4") }))
        .await?;
    let detail = server.held(&run).await?;
    assert!(
        detail.contains("tern cannot run a turn on gone, which the settings do not list."),
        "{detail}"
    );
    assert_eq!(server.step(&run, "review")?.thread, None);
    assert_eq!(server.thread_count()?, 0);

    // Added back, the same provider takes the step up. No other one did meanwhile.
    let added = json!({ "providerInstances": { "gone": { "driver": "codex", "enabled": true } } });
    std::fs::write(server.own.settings.path(), added.to_string())?;
    server.own.settings.reload();
    assert!(server.engine.resume(&run).await?);
    let turn = server.turn().await?;
    assert_eq!(turn.input["modelSelection"]["instanceId"], "gone");
    turn.answer("Fine.").await?;
    server.run_is(&run, RunStatus::Completed).await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_launch_leaves_the_step_without_a_thread() -> TestResult {
    let dir = tempfile::tempdir()?;
    let server = Server::start(dir.path(), json!({})).await?;
    let gone = json!({ "type": "project.delete", "commandId": "gone", "projectId": "p" });
    server
        .own
        .projects
        .mutate(&gone)
        .await
        .map_err(|error| error.to_string())?;
    let run = server
        .run(json!({ "review": model("codex", "gpt-5.4") }))
        .await?;
    let detail = server.held(&run).await?;
    assert!(
        detail.contains("tern could not start its thread on gpt-5.4 on codex: Project not found."),
        "{detail}"
    );
    assert_eq!(server.step(&run, "review")?.thread, None);
    assert_eq!(server.thread_count()?, 0);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_step_is_tried_again_in_its_own_thread() -> TestResult {
    let dir = tempfile::tempdir()?;
    let mut server = Server::start(dir.path(), json!({})).await?;
    let run = server
        .run(json!({ "review": model("codex", "gpt-5.4") }))
        .await?;
    let first = server.turn().await?;
    let thread = first.thread.clone();
    // As a provider without credentials reports it.
    let signed_out = json!({
        "class": "permission_error", "message": "Not signed in. Run codex login", "code": null,
        "retryable": false,
    });
    first.fail(signed_out).await?;
    let detail = server.held(&run).await?;
    assert!(
        detail.contains("Step review failed: Not signed in. Run codex login. Resume the run"),
        "{detail}"
    );

    // A person moved the thread to another model, which the step does not take for its own.
    let pick = |id: &str, model: Value| {
        json!({
            "type": "thread.model-selection.set", "commandId": id, "threadId": thread,
            "modelSelection": model,
        })
    };
    accepted(
        &server
            .client(pick("other", model("codex", "gpt-5.5")))
            .await,
    );
    assert!(server.engine.resume(&run).await?);
    let detail = server
        .until("the step being refused", |server| {
            let run = server.engine.store().run(&run)?.ok_or("no such run")?;
            let detail = run.summary.detail.unwrap_or_default();
            Ok(detail.contains("was changed since").then_some(detail))
        })
        .await?;
    assert!(
        detail.contains("it now uses gpt-5.5 on codex, not gpt-5.4 on codex"),
        "{detail}"
    );
    accepted(&server.client(pick("back", model("codex", "gpt-5.4"))).await);

    assert!(server.engine.resume(&run).await?);
    let again = server.turn().await?;
    assert_eq!(again.thread, thread);
    assert_eq!(again.input["message"]["text"], "Review the change.");
    again.answer("Fine.").await?;
    server.run_is(&run, RunStatus::Completed).await?;
    assert_eq!(server.thread_count()?, 1);
    assert_eq!(server.step(&run, "review")?.attempts, 3);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn an_exhausted_limit_pauses_the_run_on_the_provider_it_named() -> TestResult {
    let dir = tempfile::tempdir()?;
    // What would resume an ordinary thread by itself leaves a step's alone.
    let settings = json!({
        "autoResumeLimitedThreads": true, "snoozeLimitedThreads": true,
        "providerInstances": { "work": { "driver": "codex", "enabled": true } },
    });
    let mut server = Server::start(dir.path(), settings).await?;
    server.own.recover_limited_threads();
    let run = server
        .run(json!({ "review": model("codex", "gpt-5.4") }))
        .await?;
    let turn = server.turn().await?;
    let thread = turn.thread.clone();
    turn.fail(json!({
        "class": "usage_limit", "message": "You have used your plan's messages",
        "code": "rate_limit", "retryable": true, "resetAt": "2099-01-01T00:00:00.000Z",
    }))
    .await?;
    let detail = server.held(&run).await?;
    assert!(
        detail.contains(
            "codex reached its usage limit. You have used your plan's messages. The limit resets \
             at 2099-01-01 00:00 UTC. tern does not move the step to another provider or account"
        ),
        "{detail}"
    );
    let shown = server.thread(&thread)?.ok_or("the step's thread is gone")?;
    assert_eq!(shown["modelSelection"], model("codex", "gpt-5.4"));
    assert_eq!(shown.get("limitRecovery"), None);
    assert!(server.turns.try_recv().is_err());
    assert_eq!(server.runs(&thread)?.len(), 1);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_turn_that_takes_too_long_is_stopped() -> TestResult {
    let dir = tempfile::tempdir()?;
    let mut server = Server::start(dir.path(), json!({})).await?;
    let run = server
        .run(json!({ "review": model("codex", "gpt-5.4"), "minutes": 10 }))
        .await?;
    let turn = server.turn().await?;
    server.runs_are(&turn.thread, &["running"]).await?;
    server.time_is_up().await?;
    let detail = server.held(&run).await?;
    assert!(
        detail.contains("the agent did not finish in 10 minutes, so tern stopped it."),
        "{detail}"
    );
    server.runs_are(&turn.thread, &["interrupted"]).await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn cancelling_a_run_leaves_every_other_turn_running() -> TestResult {
    let dir = tempfile::tempdir()?;
    let mut server = Server::start(dir.path(), json!({})).await?;
    let mut create = crate::common::replay::create_thread("mine", "default");
    create["projectId"] = json!("p");
    create["modelSelection"] = fake_provider::selection();
    accepted(&server.client(create).await);
    server.person_asks("mine", "m-mine").await;
    let mine = server.turn().await?;

    let run = server
        .run(json!({ "review": model("codex", "gpt-5.4") }))
        .await?;
    let turn = server.turn().await?;
    server.runs_are(&turn.thread, &["running"]).await?;
    server.runs_are("mine", &["running"]).await?;
    server.engine.cancel(&run).await?;
    // The cancel waits for the turn it stops.
    assert_eq!(server.runs(&turn.thread)?[0].1, "interrupted");
    assert_eq!(server.runs("mine")?[0].1, "running");
    mine.answer("They pass.").await?;
    server.runs_are("mine", &["completed"]).await?;
    let ended = server.run_is(&run, RunStatus::Cancelled).await?;
    assert_eq!(ended.summary.detail.as_deref(), Some("Cancelled by you."));
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_cancelled_as_its_thread_starts_stops_the_turn_it_got() -> TestResult {
    let dir = tempfile::tempdir()?;
    let base = dir.path().join("own");
    for folder in ["home", "project"] {
        std::fs::create_dir_all(dir.path().join(folder))?;
    }
    let own = Own::open_with(&base, &base, scratch_tools(&dir.path().join("home")))?;
    // The step has recorded its thread and is about to launch it when it asks where it is. The
    // cancel comes then, and finds no turn to stop yet.
    let engine: Arc<OnceLock<Arc<Engine>>> = Arc::default();
    let cancelling = engine.clone();
    let environment = move || {
        let engine = cancelling.get().ok_or("no engine")?;
        let runs = engine.store().unfinished().map_err(|e| e.to_string())?;
        let run = runs.first().ok_or("no run")?.summary.id.clone();
        tokio::runtime::Handle::current()
            .block_on(engine.cancel(&run))
            .map_err(|error| error.to_string())?;
        Ok("env".to_owned())
    };
    let turns = fake_provider::controlled(&own);
    let server = Server::with_steps(own, Arc::new(environment), turns)?
        .with_project(dir.path())
        .await?;
    server.engine.set_enabled(true);
    engine
        .set(server.engine.clone())
        .map_err(|_| "the engine is set twice")?;
    let run = server
        .run(json!({ "review": model("codex", "gpt-5.4") }))
        .await?;
    server.run_is(&run, RunStatus::Cancelled).await?;
    let thread = linked(&server.step(&run, "review")?)?.thread_id;
    server
        .until("the turn being stopped", |server| {
            let runs = server.runs(&thread)?;
            let stopped = |status: &str| matches!(status, "interrupted" | "cancelled");
            Ok(matches!(runs.as_slice(), [(_, status)] if stopped(status)).then_some(()))
        })
        .await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_persons_turn_in_the_steps_thread_is_not_the_steps_to_stop() -> TestResult {
    let dir = tempfile::tempdir()?;
    let mut server = Server::start(dir.path(), json!({})).await?;
    let run = server
        .run(json!({ "review": model("codex", "gpt-5.4") }))
        .await?;
    let first = server.turn().await?;
    let thread = first.thread.clone();
    first.finish("completed").await?;
    let detail = server.held(&run).await?;
    assert!(
        detail.contains("the agent ended without an answer."),
        "{detail}"
    );

    // A person asks something in the step's thread, and the step waits behind it.
    server.person_asks(&thread, "m-person").await;
    let person = server.turn().await?;
    server.runs_are(&thread, &["completed", "running"]).await?;
    assert!(server.engine.resume(&run).await?);
    server
        .runs_are(&thread, &["completed", "running", "queued"])
        .await?;
    // Stopping the thread holds its queue, so the prompt is taken out and the step says so.
    let stop = json!({ "type": "thread.stop", "commandId": "stop", "threadId": thread });
    accepted(&server.client(stop).await);
    let detail = server.held(&run).await?;
    assert!(
        detail.contains("its thread's queue was stopped before the agent got the prompt."),
        "{detail}"
    );
    server
        .runs_are(&thread, &["completed", "interrupted", "cancelled"])
        .await?;
    drop(person);

    server.person_asks(&thread, "m-again").await;
    let person = server.turn().await?;
    assert!(server.engine.resume(&run).await?);
    let statuses = ["completed", "interrupted", "cancelled", "running", "queued"];
    server.runs_are(&thread, &statuses).await?;
    server.engine.cancel(&run).await?;
    let statuses = [
        "completed",
        "interrupted",
        "cancelled",
        "running",
        "cancelled",
    ];
    server.runs_are(&thread, &statuses).await?;
    person.answer("They pass.").await?;
    server
        .until("the person's turn completing", |server| {
            Ok((server.runs(&thread)?[3].1 == "completed").then_some(()))
        })
        .await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restart_goes_on_with_the_turn_it_cut() -> TestResult {
    let dir = tempfile::tempdir()?;
    let mut server = Server::start(dir.path(), json!({})).await?;
    let run = server
        .run(json!({ "review": model("codex", "gpt-5.4") }))
        .await?;
    let cut = server.turn().await?;
    server.begun(&cut.thread).await?;
    let base = server.killed(dir.path())?;

    let mut server = Server::restarted(dir.path(), &base).await?;
    let continued = server.turn().await?;
    assert_eq!(continued.thread, cut.thread);
    continued.answer("The change drops a lock.").await?;
    server.run_is(&run, RunStatus::Completed).await?;
    // The same attempt went on, without asking the agent again.
    assert_eq!(server.step(&run, "review")?.attempts, 1);
    assert_eq!(
        server.output(&run, "review")?["answer"],
        "The change drops a lock."
    );
    assert_eq!(server.runs(&cut.thread)?.len(), 2);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cut_turn_that_nothing_continues_waits_for_a_person() -> TestResult {
    let dir = tempfile::tempdir()?;
    let settings = json!({ "continueThreadsAfterServerUpdate": false });
    let mut server = Server::start(dir.path(), settings).await?;
    let run = server
        .run(json!({ "review": model("codex", "gpt-5.4") }))
        .await?;
    let cut = server.turn().await?;
    server.begun(&cut.thread).await?;
    let base = server.killed(dir.path())?;

    let mut server = Server::restarted(dir.path(), &base).await?;
    let detail = server.held(&run).await?;
    assert!(
        detail.contains("was interrupted: the server stopped while the agent worked"),
        "{detail}"
    );
    assert_eq!(server.step(&run, "review")?.status, StepStatus::Interrupted);
    assert!(server.engine.resume(&run).await?);
    let again = server.turn().await?;
    assert_eq!(again.thread, cut.thread);
    again.answer("Fine.").await?;
    server.run_is(&run, RunStatus::Completed).await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restart_stops_the_turn_of_a_run_cancelled_as_it_was_killed() -> TestResult {
    let dir = tempfile::tempdir()?;
    let mut server = Server::start(dir.path(), json!({})).await?;
    let run = server
        .run(json!({ "review": model("codex", "gpt-5.4") }))
        .await?;
    let cut = server.turn().await?;
    server.begun(&cut.thread).await?;
    let base = server.killed(dir.path())?;
    {
        // The cancel was recorded, and nothing had been stopped yet.
        let own = Own::open_with(&base, &base, scratch_tools(&dir.path().join("home")))?;
        let store = WorkflowStore::new(own.db.clone());
        let stopped = store.run_ended(&run, Outcome::Cancelled, None, &Value::Null)?;
        assert_eq!(stopped.len(), 1);
    }

    let server = Server::restarted(dir.path(), &base).await?;
    server
        .runs_are(&cut.thread, &["cancelled", "interrupted"])
        .await?;
    server.run_is(&run, RunStatus::Cancelled).await?;
    Ok(())
}

/// A run whose review step recorded the thread and turn it was about to ask for when the server
/// was killed, with the ids its first attempt always sends under.
fn about_to_ask(store: &WorkflowStore) -> TestResult<(String, StepThread)> {
    let (run, _) = store.start(&NewRun {
        workflow: WORKFLOW.to_owned(),
        version: 1,
        idempotency_key: "one".to_owned(),
        title: "Second opinion".to_owned(),
        input: json!({ "review": model("codex", "gpt-5.4") }),
        subject: None,
    })?;
    let run = run.summary.id;
    let attempt = store.step_started(&run, "review", StepKind::Agent)?;
    let thread = StepThread {
        thread_id: "thread:project:p:asked".to_owned(),
        environment_id: None,
        turn_id: Some(format!("message:workflow-step:{run}:review:{attempt}")),
    };
    store.step_thread(&run, "review", attempt, &thread)?;
    Ok((run, thread))
}

#[tokio::test(flavor = "multi_thread")]
async fn a_launch_that_was_never_sent_starts_over() -> TestResult {
    let dir = tempfile::tempdir()?;
    let server = Server::off(dir.path(), json!({})).await?;
    let (run, asked) = about_to_ask(server.engine.store())?;
    let base = server.killed(dir.path())?;

    let mut server = Server::restarted(dir.path(), &base).await?;
    let turn = server.turn().await?;
    assert_ne!(turn.thread, asked.thread_id);
    turn.answer("Fine.").await?;
    server.run_is(&run, RunStatus::Completed).await?;
    assert_eq!(server.thread(&asked.thread_id)?, None);
    assert_eq!(server.step(&run, "review")?.attempts, 2);
    assert_eq!(server.thread_count()?, 1);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_launch_that_was_cut_asks_again_in_the_thread_it_made() -> TestResult {
    let dir = tempfile::tempdir()?;
    let server = Server::off(dir.path(), json!({})).await?;
    let (run, asked) = about_to_ask(server.engine.store())?;
    let base = server.killed(dir.path())?;
    let (root, at, id) = (dir.path().to_owned(), base.clone(), run.clone());
    let thread = asked.clone();
    // On a runtime that goes away as soon as the launch is accepted, what gets the thread's
    // folder ready never runs, as when the server is killed there.
    let launched = std::thread::spawn(move || -> Result<(), String> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|error| error.to_string())?;
        runtime.block_on(async {
            let server = Server::open(&root, &at).map_err(|error| error.to_string())?;
            let answer = server
                .own
                .threads
                .launch_decoded(first_attempt(&id, &thread), false)
                .await;
            accepted(&answer);
            let runs = server
                .runs(&thread.thread_id)
                .map_err(|error| error.to_string())?;
            assert_eq!(runs[0].1, "preparing");
            Ok(())
        })
    });
    launched.join().map_err(|_| "the launch panicked")??;

    let mut server = Server::restarted(dir.path(), &base).await?;
    let turn = server.turn().await?;
    assert_eq!(turn.thread, asked.thread_id);
    turn.answer("Fine.").await?;
    server.run_is(&run, RunStatus::Completed).await?;
    // The first prompt never reached the agent, so asking again is safe.
    assert_eq!(server.step(&run, "review")?.attempts, 2);
    server
        .runs_are(&asked.thread_id, &["cancelled", "completed"])
        .await?;
    assert_eq!(server.thread_count()?, 1);
    Ok(())
}

/// The launch the review step's first attempt sends.
fn first_attempt(run: &str, thread: &StepThread) -> Launch {
    let strategy = Strategy::Root { branch: None };
    Launch {
        command_id: format!("command:workflow-step:{run}:review:1"),
        project_id: "p".to_owned(),
        thread_id: thread.thread_id.clone(),
        reuse: false,
        limit: None,
        message: Some(Message {
            message_id: thread.turn_id.clone().unwrap_or_default(),
            text: "Review the change.".to_owned(),
            attachments: Vec::new(),
            created_by: "agent".to_owned(),
            creation_source: "server".to_owned(),
            prepare: Some(strategy.encode()),
            title_seed: None,
            queue: false,
            delivery_intent: None,
            notification: None,
            delegated_completion: None,
            restart_continuation_of: None,
            manual_continuation_of: None,
            usage_limit_continuation_of: None,
            usage_limit_recovery_request_id: None,
            switch: None,
            fork: None,
            import: None,
            fresh_context: false,
            scheduled_task_id: None,
            explicit_queue: false,
            steer: None,
            sender_thread_id: None,
            explicit_steer: None,
            context: None,
            limit: None,
        }),
        strategy,
        create: Create {
            project_id: "p".to_owned(),
            title: "Second opinion: review".to_owned(),
            title_renamed: Some(true),
            model_selection: model("codex", "gpt-5.4"),
            runtime_mode: "full-access".to_owned(),
            interaction_mode: "default".to_owned(),
            branch: Value::Null,
            worktree_path: Value::Null,
            created_by: "agent".to_owned(),
            creation_source: "server".to_owned(),
            tool_overrides: None,
            link_origin: None,
            workflow_run: Some(WorkflowOrigin {
                environment_id: "env".to_owned(),
                run_id: run.to_owned(),
                workflow: WORKFLOW.to_owned(),
                step: "review".to_owned(),
            }),
        },
    }
}
