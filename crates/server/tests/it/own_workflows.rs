//! Workflows over the connection: what a client may ask for and what it is refused, how it follows
//! a run through its decision, and what it holds after it was away. `definitions` has the workflows
//! people define, `schedules` the schedules that start runs, `github` what issues and pull
//! requests start, `pull_requests` those a run publishes, and `worktrees` the worktrees a run made.

mod definitions;
pub(crate) mod github;
mod pull_requests;
mod schedules;
mod worktrees;

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tern_protocol::server::ServerConfig;
use tern_protocol::workflow::{
    WorkflowAgentLock, WorkflowDecision, WorkflowErrorReason, WorkflowPauseResult, WorkflowPlan,
    WorkflowPlanStep, WorkflowRequestError, WorkflowResumeResult, WorkflowRun, WorkflowRunDetail,
    WorkflowRunStatus, WorkflowRunsSnapshot, WorkflowStartResult, WorkflowStepKind, supersedes,
};
use tern_server::auth::access::{Client, Issue};
use tern_server::own::Own;
use tern_server_scheduled::workflows::agent::AgentStep;
use tern_server_scheduled::workflows::engine::{Parameter, ParameterKind, Template, Templates};
use tern_server_scheduled::workflows::plan::{
    Ask, Choice, End, Ending, Plan, PlanStep, Source, Target, Transition,
};
use tokio::sync::mpsc::UnboundedReceiver;

use crate::common::fake_provider::{self, Turn};
use crate::common::{
    Socket, Streamed, TestResult, call, call_stream, collect, connect, scratch_tools,
    serve_on_loopback, start_stream,
};

const PATIENCE: Duration = Duration::from_secs(30);
const READ: &str = "orchestration:read";
const OPERATE: &str = "orchestration:operate";
const WRITE: &str = "source-control:write";

/// An agent drafts what a person asked for, and a person decides what becomes of it.
fn draft(_: &Value) -> Result<Plan, String> {
    let draft = AgentStep {
        project_id: Source::input("/project"),
        model_selection: Source::input("/model"),
        runtime_mode: Source::Value(json!("full-access")),
        interaction_mode: Source::Value(json!("default")),
        prompt: Source::input("/request"),
        timeout_minutes: None,
        worktree: None,
    };
    Ok(Plan::new(
        Target::step("draft"),
        vec![
            draft
                .plan("draft")
                .then(Transition::To(Target::step("decide"))),
            decide("Ship the draft?").after("draft"),
        ],
    ))
}

/// One agent drafts, and another goes over the draft.
fn relay(_: &Value) -> Result<Plan, String> {
    let agent = |id: &str| {
        AgentStep {
            project_id: Source::input("/project"),
            model_selection: Source::input("/model"),
            runtime_mode: Source::Value(json!("full-access")),
            interaction_mode: Source::Value(json!("default")),
            prompt: Source::input("/request"),
            timeout_minutes: None,
            worktree: None,
        }
        .plan(id)
    };
    Ok(Plan::new(
        Target::step("draft"),
        vec![
            agent("draft").then(Transition::To(Target::step("polish"))),
            agent("polish").after("draft"),
        ],
    ))
}

/// Only a question, so a run waits for a person as soon as it starts.
fn approval(_: &Value) -> Result<Plan, String> {
    Ok(Plan::new(Target::step("decide"), vec![decide("Go on?")]))
}

/// Asks a person, and ends the run with the whole of what they decided.
fn decide(title: &str) -> PlanStep {
    let end = |ending| {
        let decided = Source::output("decide", "");
        Target::End(End::new(ending).result(decided))
    };
    let choices = vec![Choice::new("ship"), Choice::new("revise").require_reason()];
    PlanStep::ask("decide", Ask::new(Source::Value(json!(title)), choices)).then(
        Transition::choices(
            vec![
                ("ship", end(Ending::Completed)),
                ("revise", end(Ending::Stopped)),
            ],
            end(Ending::Skipped),
        ),
    )
}

const fn needs(name: &'static str, kind: ParameterKind) -> Parameter {
    Parameter::new(name, kind, true)
}

const DRAFT_INPUTS: &[Parameter] = &[
    needs("project", ParameterKind::Project),
    needs("model", ParameterKind::Model),
    needs("request", ParameterKind::Text { limit: 40 }),
];

fn templates() -> Templates {
    Templates::new(offered())
}

fn offered() -> Vec<Template> {
    vec![
        Template::new("draft", 1, DRAFT_INPUTS, draft),
        Template::new("approval", 1, &[], approval),
    ]
}

/// A server on a scratch folder with project `p`, whose agents' turns the test ends one by one.
struct Server {
    own: Arc<Own>,
    address: String,
    turns: UnboundedReceiver<Turn>,
}

impl Server {
    async fn start(root: &Path, templates: Templates, on: bool) -> TestResult<Self> {
        let base = root.join("own");
        std::fs::create_dir_all(root.join("home"))?;
        std::fs::create_dir_all(base.join("userdata"))?;
        std::fs::write(
            base.join("userdata/settings.json"),
            json!({ "workflowsEnabled": on }).to_string(),
        )?;
        let tools = scratch_tools(&root.join("home"));
        let own = Own::open_with_workflows(&base, &base, tools, templates)?;
        let turns = fake_provider::controlled(&own);
        own.run_scheduled_tasks();
        for project in ["p", "deleted"] {
            std::fs::create_dir_all(root.join(project))?;
            let project = json!({
                "type": "project.create", "commandId": project, "projectId": project,
                "title": "Project", "workspaceRoot": root.join(project),
            });
            let made = own.projects.mutate(&project).await;
            made.map_err(|error| error.to_string())?;
        }
        let gone = json!({ "type": "project.delete", "commandId": "gone", "projectId": "deleted" });
        let deleted = own.projects.mutate(&gone).await;
        deleted.map_err(|error| error.to_string())?;
        let address = format!("ws://{}/ws", serve_on_loopback(own.clone()).await?);
        Ok(Self {
            own,
            address,
            turns,
        })
    }

    /// A client called `label` whose session holds `scopes`, and what must never leave the server
    /// about it: its session's id and token.
    async fn client(&self, label: &str, scopes: &[&str]) -> TestResult<(Socket, [String; 2])> {
        let scopes: Vec<String> = scopes.iter().map(|&scope| scope.to_owned()).collect();
        let client = Client {
            label: Some(label.to_owned()),
            ..Client::default()
        };
        let issue = Issue {
            subject: "workflow-test",
            scopes: &scopes,
            method: "bearer-access-token",
            ttl_ms: 600_000,
            renewal_window_ms: None,
            proof_key: None,
            client: &client,
        };
        let now = jiff::Timestamp::now().as_millisecond();
        let issued = self.own.access.issue(&issue, now);
        let issued = issued.map_err(|error| format!("issue a test session: {error:?}"))?;
        let socket = connect(&self.address, &issued.token).await?;
        Ok((socket, [issued.session_id, issued.token]))
    }

    async fn turn(&mut self) -> TestResult<Turn> {
        tokio::time::timeout(PATIENCE, self.turns.recv())
            .await
            .map_err(|_| "no turn started")?
            .ok_or_else(|| "the fake provider is gone".into())
    }
}

/// Reads stream `id` until its latest item is one `wanted` takes, and returns it.
async fn follow<T: DeserializeOwned>(
    socket: &mut Socket,
    id: u64,
    streamed: &mut Streamed,
    wanted: impl Fn(&T) -> bool,
) -> TestResult<T> {
    let latest = |items: &[Value]| -> Option<T> {
        serde_json::from_value(items.last()?.clone())
            .ok()
            .filter(|item| wanted(item))
    };
    let done = |items: &[Value]| latest(items).is_some();
    collect(socket, id, streamed, done, PATIENCE).await?;
    latest(&streamed.items).ok_or_else(|| format!("stream {id} stopped at {streamed:?}").into())
}

fn success<T: DeserializeOwned>(exit: &Value) -> TestResult<T> {
    if exit["_tag"] != "Success" {
        return Err(format!("the call failed: {exit}").into());
    }
    Ok(serde_json::from_value(exit["value"].clone())?)
}

fn failure(exit: &Value) -> TestResult<WorkflowRequestError> {
    let error = &exit["cause"][0]["error"];
    serde_json::from_value(error.clone())
        .map_err(|_| format!("the call was not refused as a workflow request: {exit}").into())
}

fn start(workflow: &str, key: &str, input: Value) -> Value {
    json!({ "workflow": workflow, "version": 1, "input": input, "idempotencyKey": key })
}

fn draft_input() -> Value {
    json!({ "project": "p", "model": fake_provider::selection(), "request": "Write the notes." })
}

/// An open question as a client names it, with `more` beside it.
fn asking(snapshot: &WorkflowRunsSnapshot, more: Value) -> Value {
    let question = &snapshot.questions[0];
    let mut input = json!({
        "runId": question.run_id, "name": question.name, "questionId": question.question_id,
    });
    for (key, value) in more.as_object().into_iter().flatten() {
        input[key] = value.clone();
    }
    input
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_is_planned_started_followed_and_decided_over_the_connection() -> TestResult {
    let root = tempfile::tempdir()?;
    let mut server = Server::start(root.path(), templates(), true).await?;
    let (mut desk, desk_secrets) = server.client("Desk", &[READ, OPERATE]).await?;
    let (mut phone, phone_secrets) = server.client("Phone", &[READ, OPERATE]).await?;
    let mut seen = Vec::new();

    let mut runs = Streamed::default();
    start_stream(&mut desk, 1, "workflows.subscribe", &json!({})).await?;
    let first: WorkflowRunsSnapshot = follow(&mut desk, 1, &mut runs, |_| true).await?;
    let offered: Vec<_> = first
        .workflows
        .iter()
        .map(|template| (template.name.as_str(), template.version))
        .collect();
    assert_eq!(offered, [("draft", 1), ("approval", 1)]);
    assert!(first.runs.is_empty());

    // What it would do is known before it starts, and asking starts nothing.
    let input = json!({ "workflow": "draft", "version": 1, "input": draft_input() });
    let exit = call(&mut phone, 1, "workflows.plan", &input).await?;
    let plan: WorkflowPlan = success(&exit)?;
    assert_eq!(plan.start, ["draft"]);
    let kinds: Vec<_> = plan.steps.iter().map(|step| step.kind).collect();
    assert_eq!(kinds, [WorkflowStepKind::Agent, WorkflowStepKind::Ask]);
    let model = plan.steps[0].model_selection.as_ref().ok_or("no model")?;
    assert_eq!(model.0, fake_provider::selection());
    let question = plan.steps[1].question.as_ref().ok_or("no question")?;
    assert_eq!(question.title.as_deref(), Some("Ship the draft?"));

    // Sent twice, as after a lost connection, it is one run.
    let input = start("draft", "key-of-this-start", draft_input());
    let exit = call(&mut phone, 2, "workflows.start", &input).await?;
    let made: WorkflowStartResult = success(&exit)?;
    let exit = call(&mut phone, 3, "workflows.start", &input).await?;
    let again: WorkflowStartResult = success(&exit)?;
    assert!(made.started && !again.started);
    assert_eq!(made.run_id, again.run_id);

    server.turn().await?.answer("Here is the draft.").await?;
    let asked: WorkflowRunsSnapshot = follow(
        &mut desk,
        1,
        &mut runs,
        |snapshot: &WorkflowRunsSnapshot| !snapshot.questions.is_empty(),
    )
    .await?;
    assert_eq!(asked.runs.len(), 1);
    // Named after what it is about, since the start gave it no name.
    assert_eq!(asked.runs[0].title, "Project");
    let subject = asked.runs[0].subject.as_ref().ok_or("no subject")?;
    assert_eq!(
        (subject.kind.as_str(), subject.key.as_str()),
        ("project", "p")
    );

    let mut run = Streamed::default();
    let reference = json!({ "runId": made.run_id });
    start_stream(&mut desk, 2, "workflows.subscribeRun", &reference).await?;
    let detail: WorkflowRunDetail = follow(&mut desk, 2, &mut run, |_| true).await?;
    // The run follows the plan it was shown, and its draft is done.
    let mut followed = plan;
    followed.steps[0].agent_lock = Some(WorkflowAgentLock::Completed);
    assert_eq!(detail.plan, Some(followed));
    assert_eq!(detail.steps[0].result, Some(json!("Here is the draft.")));
    assert!(detail.steps[0].thread.is_some());

    // The phone decides first, so the desk is told what the phone decided.
    let ship = asking(&asked, json!({ "choice": "ship" }));
    let exit = call(&mut phone, 4, "workflows.answer", &ship).await?;
    let decision: WorkflowDecision = success(&exit)?;
    assert_eq!(decision.choice.as_deref(), Some("ship"));
    assert_eq!(decision.by.as_deref(), Some("Phone"));
    let last: WorkflowRunDetail = follow(&mut desk, 2, &mut run, |detail: &WorkflowRunDetail| {
        detail.run.status.has_ended()
    })
    .await?;
    assert_eq!(last.run.status, WorkflowRunStatus::Completed);
    assert_eq!(last.steps[1].decision.as_ref(), Some(&decision));
    // Nothing more can come of a run that ended, so its stream does.
    collect(&mut desk, 2, &mut run, |_| false, PATIENCE).await?;
    assert_eq!(
        run.exit.as_ref().map(|exit| &exit["_tag"]),
        Some(&json!("Success"))
    );
    for (id, late) in [(3, "ship"), (4, "revise")] {
        let input = asking(&asked, json!({ "choice": late, "reason": "Later." }));
        let exit = call(&mut desk, id, "workflows.answer", &input).await?;
        let error = failure(&exit)?;
        assert_eq!(error.reason, WorkflowErrorReason::Decided);
        assert_eq!(error.decision.as_deref(), Some(&decision));
        seen.push(exit);
    }

    // What only the server has a use for stays there.
    seen.extend(runs.items);
    seen.extend(run.items);
    let seen = Value::Array(seen).to_string();
    let private = [
        "key-of-this-start",
        "@agents",
        "sessionId",
        "Write the notes.",
    ];
    for private in desk_secrets
        .iter()
        .chain(&phone_secrets)
        .map(String::as_str)
        .chain(private)
        .chain([root
            .path()
            .to_str()
            .ok_or("the scratch path is not UTF-8")?])
    {
        assert!(!seen.contains(private), "{private} was sent to a client");
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_reads_and_acts_only_as_far_as_its_scopes_go() -> TestResult {
    let root = tempfile::tempdir()?;
    let server = Server::start(root.path(), templates(), true).await?;
    let (mut reader, _) = server.client("Reader", &[READ]).await?;
    let (mut other, _) = server.client("Other", &["terminal:operate"]).await?;
    let (mut operator, _) = server.client("Operator", &[READ, OPERATE]).await?;
    let acts = [
        "start",
        "pause",
        "resume",
        "cancel",
        "setPinned",
        "rename",
        "delete",
        "setStepAgents",
        "retryWithAgents",
        "answer",
        "withdraw",
        "saveTrigger",
        "setTriggerEnabled",
        "deleteTrigger",
        "saveDraft",
        "approveDefinition",
        "removeDefinition",
    ];
    let reads = [
        "subscribe",
        "subscribeRun",
        "subscribeTriggers",
        "subscribeDefinitions",
        "readDefinition",
        "history",
        "plan",
    ];
    let input = start("approval", "k", json!({}));
    let refused = |method: &str, exit: &Value, scope: &str| {
        let error = &exit["cause"][0]["error"];
        assert_eq!(
            error["_tag"], "EnvironmentAuthorizationError",
            "{method}: {exit}"
        );
        assert_eq!(error["requiredPermission"], scope, "{method}: {exit}");
    };
    for (id, method) in (1..).zip(acts) {
        let name = format!("workflows.{method}");
        refused(
            method,
            &call(&mut reader, id, &name, &input).await?,
            OPERATE,
        );
        refused(method, &call(&mut other, id, &name, &input).await?, OPERATE);
    }
    for (id, method) in (20..).zip(reads) {
        let name = format!("workflows.{method}");
        refused(method, &call(&mut other, id, &name, &input).await?, READ);
    }
    // Running workflows is not yet deleting the branches and folders they made.
    let method = "removeWorktree";
    let worktree = json!({ "runId": "r", "key": "build/1" });
    let exit = call(&mut operator, 1, "workflows.removeWorktree", &worktree).await?;
    refused(method, &exit, WRITE);
    let mut runs = Streamed::default();
    start_stream(&mut reader, 100, "workflows.subscribe", &json!({})).await?;
    let snapshot: WorkflowRunsSnapshot = follow(&mut reader, 100, &mut runs, |_| true).await?;
    assert!(snapshot.runs.is_empty(), "a refused start made a run");
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_start_the_server_cannot_stand_behind_makes_no_run() -> TestResult {
    let root = tempfile::tempdir()?;
    let server = Server::start(root.path(), templates(), true).await?;
    let (mut client, _) = server.client("Desk", &[READ, OPERATE, WRITE]).await?;

    // What is not the method's shape is no request at all.
    let run = json!({ "runId": 7 });
    for (id, (method, payload)) in (1..).zip([
        ("start", json!(null)),
        (
            "start",
            json!({ "workflow": "approval", "version": 1, "input": {} }),
        ),
        (
            "start",
            json!({ "workflow": "approval", "version": "1", "input": {}, "idempotencyKey": "k" }),
        ),
        ("start", start("approval", "k", json!("rm -rf /"))),
        ("plan", json!({ "workflow": "approval" })),
        ("history", json!({ "before": { "endedAt": "2026" } })),
        (
            "answer",
            json!({ "runId": "r", "name": "decide", "choice": "ship" }),
        ),
        ("withdraw", run.clone()),
        ("cancel", run.clone()),
        ("pause", run.clone()),
        ("resume", run.clone()),
        // Without the agent it was read with, or the one to have, a change says too little.
        (
            "setStepAgents",
            json!({ "runId": "r", "changes": [{ "step": "s", "modelSelection": null }] }),
        ),
        (
            "retryWithAgents",
            json!({ "runId": "r", "changes": [{ "step": "s", "expected": null }] }),
        ),
        ("removeWorktree", json!({ "runId": "r", "key": 1 })),
        ("subscribeRun", run),
    ]) {
        let method = format!("workflows.{method}");
        let exit = call(&mut client, id, &method, &payload).await?;
        let defect = format!("{method} payload does not match its schema");
        assert_eq!(exit["cause"][0]["defect"], defect.as_str(), "{exit}");
    }

    let with = |key: &str, value: Value| {
        let mut input = draft_input();
        input[key] = value;
        start("draft", "k", input)
    };
    let without = |key: &str| {
        let mut input = draft_input();
        input.as_object_mut().map(|input| input.shift_remove(key));
        start("draft", "k", input)
    };
    let model = |instance: &str, options: Value| json!({ "instanceId": instance, "model": "gpt-5.4", "options": options });
    let long = "x".repeat(5_000);
    let many = json!([{ "id": "effort", "value": long }]);
    let mut version = start("draft", "k", draft_input());
    version["version"] = json!(9);
    use WorkflowErrorReason::{Invalid, NotFound};
    let refused = [
        (start("unknown", "k", json!({})), NotFound, "unknown"),
        (start(&long, "k", json!({})), NotFound, "xxx"),
        (version, NotFound, "version 9"),
        // A plan, a path or a command is an input no template has.
        (with("plan", json!({ "steps": [] })), Invalid, "\"plan\""),
        (with("cwd", json!("/etc")), Invalid, "\"cwd\""),
        (with("command", json!("rm -rf /")), Invalid, "\"command\""),
        (without("project"), Invalid, "project"),
        (with("project", json!("nowhere")), NotFound, "nowhere"),
        (with("project", json!("deleted")), NotFound, "deleted"),
        (with("project", json!(["p"])), Invalid, "project"),
        (without("model"), Invalid, "model"),
        (with("model", json!("gpt-5.4")), Invalid, "model"),
        (
            with("model", model("missing", json!([]))),
            NotFound,
            "missing",
        ),
        (with("model", model("codex", many)), Invalid, "model"),
        (with("request", json!("  ")), Invalid, "request"),
        (with("request", json!(long)), Invalid, "at most 40"),
        (start("draft", " ", draft_input()), Invalid, "key"),
        (start("draft", &long, draft_input()), Invalid, "key"),
    ];
    for (id, (input, reason, about)) in (100..).zip(refused) {
        let exit = call(&mut client, id, "workflows.start", &input).await?;
        let error = failure(&exit)?;
        assert_eq!(error.reason, reason, "{input}: {error:?}");
        assert!(error.message.contains(about), "{about}: {error:?}");
        assert!(error.message.len() <= 1_000, "an input came back whole");
    }

    // Turned off, it says so instead of keeping the run for later.
    server.own.workflows.set_enabled(false);
    let input = start("approval", "k", json!({}));
    let exit = call(&mut client, 200, "workflows.start", &input).await?;
    assert_eq!(failure(&exit)?.reason, WorkflowErrorReason::Off);
    let mut runs = Streamed::default();
    start_stream(&mut client, 201, "workflows.subscribe", &json!({})).await?;
    let snapshot: WorkflowRunsSnapshot = follow(&mut client, 201, &mut runs, |_| true).await?;
    assert!(snapshot.runs.is_empty());
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_decision_on_what_is_no_longer_asked_changes_nothing() -> TestResult {
    let root = tempfile::tempdir()?;
    let server = Server::start(root.path(), templates(), true).await?;
    let (mut client, _) = server.client("Desk", &[READ, OPERATE]).await?;
    let mut runs = Streamed::default();
    start_stream(&mut client, 1, "workflows.subscribe", &json!({})).await?;
    let input = start("approval", "k", json!({}));
    let exit = call(&mut client, 2, "workflows.start", &input).await?;
    let run: WorkflowStartResult = success(&exit)?;
    let is_open = |snapshot: &WorkflowRunsSnapshot| !snapshot.questions.is_empty();
    start_stream(&mut client, 3, "workflows.subscribe", &json!({})).await?;
    let open: WorkflowRunsSnapshot = follow(&mut client, 3, &mut runs, is_open).await?;

    let stale = |more: Value| {
        let mut input = asking(&open, more);
        input["questionId"] = json!("an-earlier-asking");
        input
    };
    let of = |id: &str| json!({ "name": "decide", "questionId": id });
    let current = open.questions[0].question_id.as_str();
    use WorkflowErrorReason::{Decided, Ended, Invalid, NotFound, Stale};
    let refusals = [
        ("answer", stale(json!({ "choice": "ship" })), Stale),
        ("withdraw", stale(json!({})), Stale),
        (
            "cancel",
            json!({ "runId": run.run_id, "question": of("an-earlier-asking") }),
            Stale,
        ),
        (
            "answer",
            asking(&open, json!({ "choice": "merge" })),
            Invalid,
        ),
        (
            "answer",
            asking(&open, json!({ "choice": "revise" })),
            Invalid,
        ),
        (
            "answer",
            asking(&open, json!({ "choice": "ship", "runId": "gone" })),
            NotFound,
        ),
        ("cancel", json!({ "runId": "gone" }), NotFound),
        ("pause", json!({ "runId": "gone" }), NotFound),
        ("resume", json!({ "runId": "gone" }), NotFound),
        ("subscribeRun", json!({ "runId": "gone" }), NotFound),
    ];
    let mut id = 10;
    for (method, input, reason) in refusals {
        id += 1;
        let exit = call(&mut client, id, &format!("workflows.{method}"), &input).await?;
        let error = failure(&exit).map_err(|error| format!("{method} {input}: {error}"))?;
        assert_eq!(error.reason, reason, "{method} {input}: {error:?}");
    }
    // Every refusal left the question as it was.
    let exit = call(
        &mut client,
        30,
        "workflows.withdraw",
        &asking(&open, json!({})),
    )
    .await?;
    let decision: WorkflowDecision = success(&exit)?;
    assert_eq!(decision.choice, None);

    // Now it is decided, and once the run has ended on that it takes no more.
    let ended = json!({ "runId": run.run_id });
    call_stream(&mut client, 35, "workflows.subscribeRun", &ended).await?;
    let cancel = json!({ "runId": run.run_id, "question": of(current) });
    for (id, method, input, reason) in [
        (
            31,
            "answer",
            asking(&open, json!({ "choice": "ship" })),
            Decided,
        ),
        (32, "cancel", cancel, Decided),
        (33, "cancel", json!({ "runId": run.run_id }), Ended),
        (34, "resume", json!({ "runId": run.run_id }), Ended),
    ] {
        let exit = call(&mut client, id, &format!("workflows.{method}"), &input).await?;
        let error = failure(&exit).map_err(|error| format!("{method} {input}: {error}"))?;
        assert_eq!(error.reason, reason, "{method} {input}: {error:?}");
    }

    // The question a person cancels on is the one the run ends at.
    let input = start("approval", "k2", json!({}));
    let exit = call(&mut client, 40, "workflows.start", &input).await?;
    let run: WorkflowStartResult = success(&exit)?;
    let mut runs = Streamed::default();
    start_stream(&mut client, 41, "workflows.subscribe", &json!({})).await?;
    let open: WorkflowRunsSnapshot = follow(&mut client, 41, &mut runs, is_open).await?;
    let question = of(open.questions[0].question_id.as_str());
    let input = json!({ "runId": run.run_id, "question": question });
    success::<Value>(&call(&mut client, 42, "workflows.cancel", &input).await?)?;
    let (details, exit) = call_stream(
        &mut client,
        43,
        "workflows.subscribeRun",
        &json!({ "runId": run.run_id }),
    )
    .await?;
    success::<Value>(&exit)?;
    assert_eq!(details.len(), 1);
    assert_eq!(details[0]["run"]["status"], "cancelled");
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_step_to_come_gets_another_agent_while_its_run_is_paused() -> TestResult {
    let root = tempfile::tempdir()?;
    let relay = Template::new("relay", 1, DRAFT_INPUTS, relay);
    let mut server = Server::start(root.path(), Templates::new(vec![relay]), true).await?;
    let (mut desk, secrets) = server.client("Desk", &[READ, OPERATE]).await?;
    let (mut phone, _) = server.client("Phone", &[READ, OPERATE]).await?;
    let (mut tablet, _) = server.client("Tablet", &[READ, OPERATE]).await?;
    let input = start("relay", "k", draft_input());
    let made: WorkflowStartResult =
        success(&call(&mut phone, 1, "workflows.start", &input).await?)?;
    let draft = server.turn().await?;

    let reference = json!({ "runId": made.run_id });
    let mut run = Streamed::default();
    start_stream(&mut desk, 1, "workflows.subscribeRun", &reference).await?;
    let shows = |detail: &WorkflowRunDetail| -> Option<[WorkflowPlanStep; 2]> {
        detail.plan.clone()?.steps.try_into().ok()
    };
    let detail: WorkflowRunDetail = follow(&mut desk, 1, &mut run, |_| true).await?;
    let [drafting, polishing] = shows(&detail).ok_or("no plan")?;
    assert_eq!(
        (drafting.agent_editable, drafting.agent_lock),
        (false, Some(WorkflowAgentLock::Running))
    );
    assert_eq!(
        (polishing.agent_editable, polishing.agent_lock),
        (true, None)
    );

    // The draft goes on, and nothing after it starts.
    for (id, paused) in [(2, true), (3, false)] {
        let exit = call(&mut phone, id, "workflows.pause", &reference).await?;
        assert_eq!(success::<WorkflowPauseResult>(&exit)?.paused, paused);
    }
    let change = |step: &str| {
        json!({ "runId": made.run_id, "changes": [{
            "step": step, "expected": polishing.model_selection,
            "modelSelection": { "instanceId": fake_provider::INSTANCE, "model": "gpt-5.5" },
        }] })
    };
    success::<()>(&call(&mut phone, 4, "workflows.setStepAgents", &change("polish")).await?)?;
    use WorkflowErrorReason::{Invalid, Stale, Started};
    for (id, method, step, reason) in [
        // The tablet still has the agent from before the phone changed it.
        (1, "setStepAgents", "polish", Stale),
        (2, "setStepAgents", "draft", Started),
        (3, "retryWithAgents", "draft", Started),
        (4, "retryWithAgents", "polish", Invalid),
    ] {
        let exit = call(
            &mut tablet,
            id,
            &format!("workflows.{method}"),
            &change(step),
        )
        .await?;
        let error = failure(&exit)?;
        assert_eq!(error.reason, reason, "{method} {step}: {error:?}");
    }
    let changed = |detail: &WorkflowRunDetail| {
        shows(detail).is_some_and(|[_, polish]| {
            let model = polish.model_selection.map(|model| model.0);
            model.is_some_and(|model| model["model"] == "gpt-5.5")
        })
    };
    let detail: WorkflowRunDetail = follow(&mut desk, 1, &mut run, changed).await?;
    assert_eq!(detail.run.status, WorkflowRunStatus::Paused);

    draft.answer("Here is the draft.").await?;
    let drafted = |detail: &WorkflowRunDetail| {
        shows(detail)
            .is_some_and(|[draft, _]| draft.agent_lock == Some(WorkflowAgentLock::Completed))
    };
    follow(&mut desk, 1, &mut run, drafted).await?;
    assert!(server.turns.try_recv().is_err());
    let exit = call(&mut phone, 5, "workflows.resume", &reference).await?;
    assert!(success::<WorkflowResumeResult>(&exit)?.resumed);
    let polish = server.turn().await?;
    assert_eq!(polish.input["modelSelection"]["model"], "gpt-5.5");
    polish.answer("It reads well.").await?;
    let ended = |detail: &WorkflowRunDetail| detail.run.status.has_ended();
    follow(&mut desk, 1, &mut run, ended).await?;
    // Who changed it stays on the server.
    let seen = Value::Array(run.items).to_string();
    for private in secrets {
        assert!(!seen.contains(&private));
    }
    assert!(!seen.contains("sessionId"));
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn every_client_sees_a_run_pinned_renamed_and_deleted() -> TestResult {
    let root = tempfile::tempdir()?;
    let server = Server::start(root.path(), templates(), true).await?;
    let (mut phone, _) = server.client("Phone", &[READ, OPERATE]).await?;
    let (mut desk, _) = server.client("Desk", &[READ]).await?;
    let (mut page, _) = server.client("Page", &[READ]).await?;
    let input = start("approval", "k", json!({}));
    let made: WorkflowStartResult =
        success(&call(&mut phone, 1, "workflows.start", &input).await?)?;
    let run = json!({ "runId": made.run_id });
    let mut runs = Streamed::default();
    start_stream(&mut desk, 1, "workflows.subscribe", &json!({})).await?;
    let is_open = |snapshot: &WorkflowRunsSnapshot| !snapshot.questions.is_empty();
    follow(&mut desk, 1, &mut runs, is_open).await?;
    let mut open = Streamed::default();
    start_stream(&mut page, 1, "workflows.subscribeRun", &run).await?;

    let pin = json!({ "runId": made.run_id, "pinned": true });
    success::<()>(&call(&mut phone, 2, "workflows.setPinned", &pin).await?)?;
    let name = json!({ "runId": made.run_id, "title": "Release notes" });
    success::<()>(&call(&mut phone, 3, "workflows.rename", &name).await?)?;
    let is_named = |run: &WorkflowRun| run.title == "Release notes" && run.pinned_at.is_some();
    let named = |snapshot: &WorkflowRunsSnapshot| is_named(&snapshot.runs[0]);
    follow(&mut desk, 1, &mut runs, named).await?;
    let named = |detail: &WorkflowRunDetail| is_named(&detail.run);
    follow(&mut page, 1, &mut open, named).await?;

    // It waits for a decision, so it goes on.
    let error = failure(&call(&mut phone, 4, "workflows.delete", &run).await?)?;
    assert_eq!(error.reason, WorkflowErrorReason::Invalid, "{error:?}");
    success::<Value>(&call(&mut phone, 5, "workflows.cancel", &run).await?)?;
    success::<()>(&call(&mut phone, 6, "workflows.delete", &run).await?)?;
    let gone = |snapshot: &WorkflowRunsSnapshot| snapshot.runs.is_empty();
    follow(&mut desk, 1, &mut runs, gone).await?;
    use WorkflowErrorReason::{Invalid, NotFound};
    for (id, method, input, reason) in [
        (7, "subscribeRun", &run, NotFound),
        (8, "delete", &run, NotFound),
        (9, "rename", &name, NotFound),
        (10, "setPinned", &pin, NotFound),
        // The start that made it, sent again, makes no other.
        (11, "start", &input, Invalid),
    ] {
        let exit = call(&mut phone, id, &format!("workflows.{method}"), input).await?;
        let error = failure(&exit).map_err(|error| format!("{method}: {error}"))?;
        assert_eq!(error.reason, reason, "{method}: {error:?}");
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_client_that_was_away_replaces_what_it_held() -> TestResult {
    let root = tempfile::tempdir()?;
    let server = Server::start(root.path(), templates(), true).await?;
    let (mut other, _) = server.client("Other", &[READ, OPERATE]).await?;
    let (mut client, _) = server.client("Desk", &[READ]).await?;
    let mut before = Streamed::default();
    start_stream(&mut client, 1, "workflows.subscribe", &json!({})).await?;
    follow(&mut client, 1, &mut before, |_: &WorkflowRunsSnapshot| true).await?;
    let input = start("approval", "k", json!({}));
    success::<WorkflowStartResult>(&call(&mut other, 1, "workflows.start", &input).await?)?;
    let is_open = |snapshot: &WorkflowRunsSnapshot| !snapshot.questions.is_empty();
    let held = follow(&mut client, 1, &mut before, is_open).await?;
    drop(client);

    // The question is answered while the client is away.
    let ship = asking(&held, json!({ "choice": "ship" }));
    success::<WorkflowDecision>(&call(&mut other, 2, "workflows.answer", &ship).await?)?;
    let (mut client, _) = server.client("Desk", &[READ]).await?;
    let mut after = Streamed::default();
    start_stream(&mut client, 1, "workflows.subscribe", &json!({})).await?;
    let ended =
        |snapshot: &WorkflowRunsSnapshot| snapshot.runs.iter().all(|run| run.status.has_ended());
    let now = follow(&mut client, 1, &mut after, ended).await?;
    assert!(now.questions.is_empty());
    assert_eq!(now.runs.len(), 1);

    // Whichever order they come in, a client ends up with the newest.
    let mut frames: Vec<WorkflowRunsSnapshot> = before
        .items
        .into_iter()
        .chain(after.items)
        .map(serde_json::from_value)
        .collect::<Result<_, _>>()?;
    assert!(frames.is_sorted_by_key(|frame| frame.revision));
    for _ in 0..frames.len() {
        frames.rotate_left(1);
        let kept = frames
            .iter()
            .fold(None, |held: Option<&WorkflowRunsSnapshot>, frame| {
                if supersedes(frame.revision, held.map(|held| held.revision)) {
                    Some(frame)
                } else {
                    held
                }
            });
        assert_eq!(kept, Some(&now));
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn scheduled_tasks_go_on_beside_a_server_without_workflows() -> TestResult {
    let root = tempfile::tempdir()?;
    let server = Server::start(root.path(), Templates::new(Vec::new()), false).await?;
    let (mut client, _) = server.client("Desk", &[READ, OPERATE]).await?;
    let mut config = Streamed::default();
    start_stream(&mut client, 1, "subscribeServerConfig", &json!({})).await?;
    collect(
        &mut client,
        1,
        &mut config,
        |items| !items.is_empty(),
        PATIENCE,
    )
    .await?;
    let config: ServerConfig = serde_json::from_value(config.items[0]["config"].clone())?;
    assert!(config.supports_workflows());

    let mut tasks = Streamed::default();
    start_stream(&mut client, 2, "scheduledTasks.subscribe", &json!({})).await?;
    let has = |count: usize| {
        move |items: &[Value]| {
            let last = items.last().and_then(|list| list["tasks"].as_array());
            last.is_some_and(|tasks| tasks.len() == count)
        }
    };
    collect(&mut client, 2, &mut tasks, has(0), PATIENCE).await?;
    let (mut other, _) = server.client("Other", &[READ, OPERATE]).await?;
    let task = json!({
        "commandId": "c", "title": "Daily summary", "prompt": "Summarize the day",
        "enabled": true, "schedule": { "type": "interval", "everyMs": 3_600_000 },
        "projectId": "p", "workspaceStrategy": { "type": "root" },
        "modelSelection": fake_provider::selection(), "runtimeMode": "full-access",
        "interactionMode": "default",
    });
    success::<Value>(&call(&mut other, 1, "scheduledTasks.upsert", &task).await?)?;
    collect(&mut client, 2, &mut tasks, has(1), PATIENCE).await?;
    assert!(has(1)(&tasks.items), "{tasks:?}");

    // It has no workflow to start, and says so.
    let mut runs = Streamed::default();
    start_stream(&mut other, 2, "workflows.subscribe", &json!({})).await?;
    let snapshot: WorkflowRunsSnapshot = follow(&mut other, 2, &mut runs, |_| true).await?;
    assert!(snapshot.workflows.is_empty());
    let input = start("draft", "k", draft_input());
    let exit = call(&mut other, 3, "workflows.start", &input).await?;
    assert_eq!(failure(&exit)?.reason, WorkflowErrorReason::NotFound);
    // A method this server does not have is told apart from one that failed.
    let exit = call(&mut other, 4, "workflows.unheard", &json!({})).await?;
    let defect = "Unknown request tag: workflows.unheard";
    assert_eq!(exit["cause"][0]["defect"], defect);
    Ok(())
}
