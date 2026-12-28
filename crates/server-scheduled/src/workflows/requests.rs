//! What clients ask of workflows over their connection (`tern_protocol::workflow`), which has
//! checked that their session may ask it.
//!
//! - A client names a template and its inputs, and each input is checked here as the template
//!   declares it ([`Parameter`]): a project and a provider instance this server has, and words of a
//!   length it takes. An input the template does not declare is refused, so nothing that looks like
//!   a plan, a path or a command gets any further. A model the project can stand in for is filled
//!   in here, so the run keeps the one it started with.
//! - `agents` has what they ask of the agents of a run's steps, each checked against what its step
//!   needs of one.
//! - [`coordinator`] has what the agent of a thread asks of the runs it starts, with the same checks.
//! - `definitions` has what they ask of the workflows people and agents define: to read one, save a
//!   draft, approve it by its hash and remove it.
//! - `triggers` has what they ask of the schedules that start workflows, whose inputs are checked
//!   the same way when a person saves one or turns one on.
//! - What a request changes is carried through on a task of its own, so a client that goes away
//!   right after asking leaves nothing half done, such as a cancelled run whose agents work on.
//! - A refusal says what went wrong and what to do next ([`WorkflowRequestError`]). What failed
//!   inside the server goes to its log, not to the client.

mod agents;
pub mod coordinator;
mod definitions;
mod triggers;

use std::collections::HashMap;
use std::future::Future;
use std::sync::Arc;

use rusqlite::{OptionalExtension, Transaction};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::value::RawValue;
use serde_json::{Map, Value, json};
use tern_protocol::ids::WorkflowRunId;
use tern_protocol::workflow::{
    ANSWER_WORKFLOW_QUESTION, APPROVE_WORKFLOW_DEFINITION, CANCEL_WORKFLOW_RUN,
    DELETE_WORKFLOW_RUN, DELETE_WORKFLOW_TRIGGER, PAUSE_WORKFLOW_RUN, PIN_WORKFLOW_RUN,
    PLAN_WORKFLOW, READ_WORKFLOW_DEFINITION, REMOVE_WORKFLOW_DEFINITION, REMOVE_WORKFLOW_WORKTREE,
    RENAME_WORKFLOW_RUN, RESUME_WORKFLOW_RUN, RETRY_WORKFLOW_STEPS, SAVE_WORKFLOW_DRAFT,
    SAVE_WORKFLOW_TRIGGER, SET_WORKFLOW_STEP_AGENTS, SET_WORKFLOW_TRIGGER_ENABLED, START_WORKFLOW,
    WITHDRAW_WORKFLOW_QUESTION, WORKFLOW_HISTORY, WorkflowAnswerInput, WorkflowCancelInput,
    WorkflowDecision, WorkflowErrorReason, WorkflowHistoryInput, WorkflowPauseResult,
    WorkflowPinInput, WorkflowPlan, WorkflowPlanInput, WorkflowRenameInput, WorkflowRequestError,
    WorkflowResumeResult, WorkflowRunRef, WorkflowStartInput, WorkflowStartResult,
    WorkflowWithdrawInput, WorkflowWorktree, WorkflowWorktreeRef,
};
use tern_server_threads::threads::{Answer, Threads};
use tern_server_threads::turns::intake::model_selection;
use tern_server_vcs::worktrees::project_setting;
use tern_server_wire::schema::js_trim;

use super::agents::{Agents, Assigned, When};
use super::engine::{Engine, EngineError, Parameter, ParameterKind, Start, Template};
use super::questions::{self, Person, QuestionError, Respondent};
use super::store::{StoreError, WorkflowStore, cut};
use super::views::{decision, view_plan, worktree};
use super::workspace::{RemoveError, Workspaces};
use super::{NewRun, Subject};

/// How long the key a start is named by, and an id an input names, may be, in UTF-16 units.
const KEY_LIMIT: usize = 200;
/// How long a model selection may be, as JSON in UTF-16 units.
const MODEL_LIMIT: usize = 4_000;
/// How long a refusal may be, in UTF-16 units: it can name what the client sent.
const REFUSAL_LIMIT: usize = 1_000;

type Asked<T> = Result<T, WorkflowRequestError>;

/// Answers `method`, one of the workflow methods that answer once, with its `payload`. `who` is the
/// client's session, which decides questions under its own name.
pub async fn call(
    engine: &Arc<Engine>,
    threads: &Arc<Threads>,
    workspaces: &Arc<Workspaces>,
    method: &str,
    payload: Option<&RawValue>,
    who: Person,
) -> Answer {
    let (engine, threads, workspaces) = (engine.clone(), threads.clone(), workspaces.clone());
    let answer = answered(engine, threads, workspaces, method, payload, who).await;
    answer.unwrap_or_else(|| Answer::Defect(mismatch(method)))
}

/// `None` when the payload is not the method's.
async fn answered(
    engine: Arc<Engine>,
    threads: Arc<Threads>,
    workspaces: Arc<Workspaces>,
    method: &str,
    payload: Option<&RawValue>,
    who: Person,
) -> Option<Answer> {
    Some(match method {
        WORKFLOW_HISTORY => {
            let input: WorkflowHistoryInput = read(payload)?;
            exit(engine.history(input.before).await.map_err(Into::into))
        }
        PLAN_WORKFLOW => {
            let input = read(payload)?;
            exit(plan(&engine, &threads, input).await)
        }
        START_WORKFLOW => {
            let input = read(payload)?;
            exit(carried(async move { start(&engine, &threads, input).await }).await)
        }
        PAUSE_WORKFLOW_RUN => {
            let input = read(payload)?;
            exit(carried(async move { pause(&engine, input).await }).await)
        }
        SET_WORKFLOW_STEP_AGENTS => {
            let input = read(payload)?;
            let change =
                async move { agents::change(&engine, &threads, input, When::Ahead, who).await };
            exit(carried(change).await)
        }
        RETRY_WORKFLOW_STEPS => {
            let input = read(payload)?;
            let retry =
                async move { agents::change(&engine, &threads, input, When::Again, who).await };
            exit(carried(retry).await)
        }
        RESUME_WORKFLOW_RUN => {
            let input = read(payload)?;
            exit(carried(async move { resume(&engine, input).await }).await)
        }
        CANCEL_WORKFLOW_RUN => {
            let input = read(payload)?;
            exit(carried(async move { cancel(&engine, input, who).await }).await)
        }
        PIN_WORKFLOW_RUN => {
            let WorkflowPinInput { run_id, pinned } = read(payload)?;
            exit(edit(&engine, move |store| store.pin_run(run_id.as_str(), pinned)).await)
        }
        RENAME_WORKFLOW_RUN => {
            let WorkflowRenameInput { run_id, title } = read(payload)?;
            exit(
                edit(&engine, move |store| {
                    store.rename_run(run_id.as_str(), &title)
                })
                .await,
            )
        }
        DELETE_WORKFLOW_RUN => {
            let WorkflowRunRef { run_id } = read(payload)?;
            exit(edit(&engine, move |store| store.delete_run(run_id.as_str())).await)
        }
        ANSWER_WORKFLOW_QUESTION => {
            let input = read(payload)?;
            exit(carried(async move { answer(&engine, input, who).await }).await)
        }
        WITHDRAW_WORKFLOW_QUESTION => {
            let input = read(payload)?;
            exit(carried(async move { withdraw(&engine, input, who).await }).await)
        }
        REMOVE_WORKFLOW_WORKTREE => {
            let input = read(payload)?;
            exit(remove(&workspaces, input).await)
        }
        SAVE_WORKFLOW_TRIGGER => {
            let input = read(payload)?;
            exit(carried(async move { triggers::save(&engine, &threads, input).await }).await)
        }
        SET_WORKFLOW_TRIGGER_ENABLED => {
            let input = read(payload)?;
            exit(carried(async move { triggers::switch(&engine, &threads, input).await }).await)
        }
        DELETE_WORKFLOW_TRIGGER => {
            let input = read(payload)?;
            exit(carried(async move { triggers::delete(&engine, input).await }).await)
        }
        READ_WORKFLOW_DEFINITION => {
            let input = read(payload)?;
            exit(definitions::read(&engine, input).await)
        }
        SAVE_WORKFLOW_DRAFT => {
            let input = read(payload)?;
            exit(carried(async move { definitions::save(&engine, input, who).await }).await)
        }
        APPROVE_WORKFLOW_DEFINITION => {
            let input = read(payload)?;
            exit(carried(async move { definitions::approve(&engine, input, who).await }).await)
        }
        REMOVE_WORKFLOW_DEFINITION => {
            let input = read(payload)?;
            exit(carried(async move { definitions::remove(&engine, input, who).await }).await)
        }
        _ => Answer::Defect(format!("Unknown request tag: {method}")),
    })
}

/// What a payload that cannot be read ends its call with.
pub fn mismatch(method: &str) -> String {
    format!("{method} payload does not match its schema")
}

/// The payload as `T`; `None` when it is not one.
pub fn read<T: DeserializeOwned>(payload: Option<&RawValue>) -> Option<T> {
    serde_json::from_str(payload?.get()).ok()
}

/// A refusal as its call fails with it.
pub fn refusal(error: impl Into<WorkflowRequestError>) -> Value {
    serde_json::to_value(error.into()).unwrap_or_default()
}

fn exit<T: Serialize>(answer: Asked<T>) -> Answer {
    match answer.map(serde_json::to_value) {
        Ok(Ok(answer)) => Answer::Exit(Ok(answer)),
        Ok(Err(error)) => Answer::Defect(error.to_string()),
        Err(error) => Answer::Exit(Err(refusal(error))),
    }
}

/// Runs `work` to its end, also when whoever waits for it goes away.
async fn carried<T: Send + 'static, E: From<WorkflowRequestError> + Send + 'static>(
    work: impl Future<Output = Result<T, E>> + Send + 'static,
) -> Result<T, E> {
    tokio::spawn(work).await.unwrap_or_else(|error| {
        tracing::error!(%error, "a workflow request ended early");
        let failed = failed(
            "tern had an internal error while it did this. Reload the workflows to see how they \
             stand.",
        );
        Err(failed.into())
    })
}

async fn plan(
    engine: &Arc<Engine>,
    threads: &Arc<Threads>,
    input: WorkflowPlanInput,
) -> Asked<WorkflowPlan> {
    let (workflow, version, by) = (&input.workflow, input.version, Start::Manual);
    let checked = checked(engine, threads, workflow, version, input.input, by);
    let Checked {
        template, inputs, ..
    } = checked.await?;
    let plan = template.plan(&inputs)?;
    let agents = Agents {
        plan: &plan,
        input: &inputs,
        outputs: &HashMap::new(),
        assigned: &Assigned::default(),
    };
    Ok(view_plan(agents, None))
}

async fn start(
    engine: &Arc<Engine>,
    threads: &Arc<Threads>,
    input: WorkflowStartInput,
) -> Asked<WorkflowStartResult> {
    let key = js_trim(&input.idempotency_key);
    if key.is_empty() || longer(key, KEY_LIMIT) {
        return Err(invalid(format!(
            "A start needs a key of 1 to {KEY_LIMIT} characters, so that sending it again does \
             not start a second run."
        )));
    }
    let (workflow, version, by) = (&input.workflow, input.version, Start::Manual);
    let checked = checked(engine, threads, workflow, version, input.input, by);
    let Checked {
        template,
        inputs,
        subject,
    } = checked.await?;
    let (run, started) = engine
        .start(NewRun {
            idempotency_key: key.to_owned(),
            title: title(input.title.as_deref(), subject.as_ref(), &template),
            workflow: input.workflow,
            version: input.version,
            input: inputs,
            subject,
        })
        .await?;
    Ok(WorkflowStartResult {
        run_id: WorkflowRunId(run.summary.id),
        started,
    })
}

/// What a run is called: what its client named it, or what it is about, or its workflow.
fn title(given: Option<&str>, subject: Option<&Subject>, template: &Template) -> String {
    let defined = template.defined.as_ref();
    let about = subject.map(|subject| subject.title.as_str());
    let defined = defined.and_then(|defined| defined.title.as_deref());
    [given, about, defined]
        .into_iter()
        .flatten()
        .map(js_trim)
        .find(|title| !title.is_empty())
        .unwrap_or(&template.workflow)
        .to_owned()
}

async fn pause(engine: &Arc<Engine>, input: WorkflowRunRef) -> Asked<WorkflowPauseResult> {
    let paused = engine.pause(input.run_id.as_str()).await?;
    Ok(WorkflowPauseResult { paused })
}

async fn resume(engine: &Arc<Engine>, input: WorkflowRunRef) -> Asked<WorkflowResumeResult> {
    let resumed = engine.resume(input.run_id.as_str()).await?;
    Ok(WorkflowResumeResult { resumed })
}

async fn cancel(engine: &Arc<Engine>, input: WorkflowCancelInput, who: Person) -> Asked<()> {
    let run = input.run_id.as_str();
    match input.question {
        None => engine.cancel(run).await?,
        Some(question) => {
            engine
                .cancel_asked(
                    run,
                    &question.name,
                    question.question_id.as_str(),
                    Respondent::Person(who),
                )
                .await?;
        }
    }
    Ok(())
}

/// Changes what a person made of a run, which the engine takes no part in. It is one transaction,
/// which runs to its end also when whoever waits for it goes away.
async fn edit(
    engine: &Arc<Engine>,
    change: impl FnOnce(&WorkflowStore) -> Result<(), StoreError> + Send + 'static,
) -> Asked<()> {
    Ok(engine.store().blocking(change).await?)
}

async fn answer(
    engine: &Arc<Engine>,
    input: WorkflowAnswerInput,
    who: Person,
) -> Asked<WorkflowDecision> {
    let answer = questions::Answer {
        choice: input.choice,
        reason: input.reason,
    };
    let output = engine
        .answer(
            input.run_id.as_str(),
            &input.name,
            input.question_id.as_str(),
            answer,
            Respondent::Person(who),
        )
        .await?;
    made(&output)
}

async fn withdraw(
    engine: &Arc<Engine>,
    input: WorkflowWithdrawInput,
    who: Person,
) -> Asked<WorkflowDecision> {
    let output = engine
        .withdraw(
            input.run_id.as_str(),
            &input.name,
            input.question_id.as_str(),
            input.reason,
            Respondent::Person(who),
        )
        .await?;
    made(&output)
}

/// Carried through by [`Workspaces::remove`] itself.
async fn remove(
    workspaces: &Arc<Workspaces>,
    input: WorkflowWorktreeRef,
) -> Asked<WorkflowWorktree> {
    let left = workspaces.remove(input.run_id.as_str(), &input.key).await?;
    Ok(worktree(left))
}

/// The decision a step's `output` records.
fn made(output: &Value) -> Asked<WorkflowDecision> {
    decision(output).ok_or_else(|| {
        failed("The question was decided, but tern cannot read how. Reload the run to see it.")
    })
}

/// What a run can start with.
struct Checked {
    template: Template,
    /// Each input as the template declares it and as the server reads it.
    inputs: Value,
    /// What the run is about: the project it works in.
    subject: Option<Subject>,
}

/// Checks the inputs `given` for a run of the workflow that `by` starts. One that GitHub fills in
/// then is left out.
async fn checked(
    engine: &Arc<Engine>,
    threads: &Arc<Threads>,
    workflow: &str,
    version: u32,
    mut given: Map<String, Value>,
    by: Start,
) -> Asked<Checked> {
    let template = engine.template(workflow, version).await?;
    let mut filled = None;
    if by == Start::Github {
        template.startable(by)?;
        let defined = template.defined.as_ref();
        filled = defined.and_then(|defined| defined.github.as_deref());
    }
    if let Some(filled) = filled.filter(|filled| given.contains_key(*filled)) {
        return Err(invalid(format!(
            "The input {filled} is for the issue or the pull request that starts a run. Leave it \
             out."
        )));
    }
    if let Some(unknown) = given
        .keys()
        .find(|name| !template.parameters.iter().any(|known| known.name == **name))
    {
        return Err(invalid(format!(
            "The {workflow} workflow takes no input named {:?}. It takes {}.",
            cut(unknown, KEY_LIMIT),
            takes(&template),
        )));
    }
    let mut inputs = Map::new();
    let mut subject = None;
    for parameter in &template.parameters {
        let mut value = given
            .shift_remove(&*parameter.name)
            .filter(|value| !value.is_null())
            .or_else(|| parameter.default.clone());
        if value.is_none()
            && parameter.kind == ParameterKind::ProjectModel
            && let Some(project) = &subject
        {
            value = Some(project_model(engine, threads, parameter, project).await?);
        }
        let Some(value) = value else {
            if parameter.required && filled != Some(&*parameter.name) {
                return Err(invalid(format!(
                    "The {workflow} workflow needs its input {}.",
                    parameter.name
                )));
            }
            continue;
        };
        let value = match parameter.kind {
            ParameterKind::Text { limit } => Value::String(words(parameter, value, limit)?),
            ParameterKind::Model | ParameterKind::ProjectModel => {
                model(threads, parameter, &value)?
            }
            ParameterKind::Project => {
                let about = project(engine, words(parameter, value, KEY_LIMIT)?).await?;
                let id = Value::String(about.key.clone());
                subject.get_or_insert(about);
                id
            }
        };
        inputs.insert(parameter.name.clone().into_owned(), value);
    }
    Ok(Checked {
        template,
        inputs: Value::Object(inputs),
        subject,
    })
}

fn takes(template: &Template) -> String {
    match template.parameters.as_slice() {
        [] => "none".to_owned(),
        parameters => parameters
            .iter()
            .map(|parameter| &*parameter.name)
            .collect::<Vec<_>>()
            .join(", "),
    }
}

/// Text that says something, of at most `limit` UTF-16 units.
fn words(parameter: &Parameter, value: Value, limit: usize) -> Asked<String> {
    let name = &parameter.name;
    match value {
        Value::String(text) if js_trim(&text).is_empty() => {
            Err(invalid(format!("The input {name} is empty.")))
        }
        Value::String(text) if longer(&text, limit) => Err(invalid(format!(
            "The input {name} is too long: it can have at most {limit} characters."
        ))),
        Value::String(text) => Ok(text),
        _ => Err(invalid(format!("The input {name} is not text."))),
    }
}

/// A provider instance this server can run, with its model.
fn model(threads: &Threads, parameter: &Parameter, value: &Value) -> Asked<Value> {
    let name = &parameter.name;
    selection(threads, value).map_err(|unusable| match unusable {
        Unusable::Unreadable => invalid(format!(
            "The input {name} names no provider and model that tern can read. Pick a model again."
        )),
        Unusable::Unavailable(what) => refused(
            WorkflowErrorReason::NotFound,
            format!(
                "tern cannot run {what}, which the input {name} names. Check the provider in \
                 tern's settings, or pick another model."
            ),
        ),
    })
}

/// Why no agent works on what a client picked.
enum Unusable {
    /// It names no provider and model.
    Unreadable,
    /// This server cannot run the provider, as in "a turn on the disabled provider codex".
    Unavailable(String),
}

/// The provider instance and the model `value` names, as the server reads them.
fn selection(threads: &Threads, value: &Value) -> Result<Value, Unusable> {
    let selection = model_selection(Some(value))
        .ok()
        .filter(|selection| !longer(&selection.to_string(), MODEL_LIMIT))
        .ok_or(Unusable::Unreadable)?;
    match threads.unavailable(selection["instanceId"].as_str().unwrap_or_default()) {
        None => Ok(selection),
        Some(what) => Err(Unusable::Unavailable(what)),
    }
}

/// The project, when this server has it and it was not deleted.
async fn project(engine: &Arc<Engine>, id: String) -> Asked<Subject> {
    let key = id.clone();
    let title = engine
        .store()
        .blocking(move |store| store.snapshot(|transaction| project_title(transaction, &key)))
        .await?;
    let Some(title) = title else {
        return Err(refused(
            WorkflowErrorReason::NotFound,
            format!("This server has no project {id}. Pick another project."),
        ));
    };
    Ok(Subject {
        kind: "project".to_owned(),
        address: json!({ "projectId": id }),
        key: id,
        title,
        url: None,
    })
}

/// The model new threads of the `project` take: its own, or the one the settings give it.
async fn project_model(
    engine: &Arc<Engine>,
    threads: &Threads,
    parameter: &Parameter,
    project: &Subject,
) -> Asked<Value> {
    let key = project.key.clone();
    let own = engine
        .store()
        .blocking(move |store| {
            store.snapshot(|transaction| {
                transaction
                    .prepare_cached(
                        "SELECT default_model_selection_json FROM projection_projects \
                         WHERE project_id = ?1",
                    )?
                    .query_row([&key], |row| row.get::<_, Option<String>>(0))
                    .optional()
                    .map_err(StoreError::from)
            })
        })
        .await?
        .flatten();
    let own = own.and_then(|own| serde_json::from_str::<Value>(&own).ok());
    let settings = threads.settings();
    [
        own.as_ref(),
        Some(project_setting(
            &settings,
            &project.key,
            "defaultModelSelection",
        )),
    ]
    .into_iter()
    .flatten()
    .find(|model| !model.is_null())
    .cloned()
    .ok_or_else(|| {
        invalid(format!(
            "The project {} has no model of its own to use for the input {}. Pick a model.",
            project.title, parameter.name
        ))
    })
}

fn project_title(
    transaction: &Transaction<'_>,
    project_id: &str,
) -> Result<Option<String>, StoreError> {
    Ok(transaction
        .prepare_cached(
            "SELECT title FROM projection_projects WHERE project_id = ?1 AND deleted_at IS NULL",
        )?
        .query_row([project_id], |row| row.get(0))
        .optional()?)
}

fn longer(text: &str, limit: usize) -> bool {
    cut(text, limit).len() < text.len()
}

fn refused(reason: WorkflowErrorReason, message: impl AsRef<str>) -> WorkflowRequestError {
    WorkflowRequestError {
        message: cut(message.as_ref(), REFUSAL_LIMIT).to_owned(),
        reason,
        decision: None,
    }
}

fn invalid(message: impl AsRef<str>) -> WorkflowRequestError {
    refused(WorkflowErrorReason::Invalid, message)
}

fn failed(message: impl AsRef<str>) -> WorkflowRequestError {
    refused(WorkflowErrorReason::Failed, message)
}

impl From<StoreError> for WorkflowRequestError {
    fn from(error: StoreError) -> Self {
        let reason = match &error {
            StoreError::NoRun(_) | StoreError::NoStep { .. } | StoreError::NotApproved { .. } => {
                WorkflowErrorReason::NotFound
            }
            StoreError::Ended { .. } => WorkflowErrorReason::Ended,
            StoreError::Unfinished(_)
            | StoreError::Deleted(_)
            | StoreError::StepCompleted { .. }
            | StoreError::StaleAttempt { .. } => WorkflowErrorReason::Invalid,
            // What the database said, and what a record holds, is for the server's log.
            StoreError::Sqlite(_) | StoreError::Interrupted(_) => {
                tracing::warn!(%error, "a workflow request failed");
                return failed(
                    "tern could not read or save its workflow records. Try again, and restart \
                     tern if it keeps happening.",
                );
            }
            StoreError::Unreadable(_) => {
                tracing::warn!(%error, "a workflow request failed");
                return failed(
                    "tern cannot read one of its workflow records. A newer version of tern may \
                     have written it; update tern to read it.",
                );
            }
        };
        refused(reason, error.to_string())
    }
}

impl From<EngineError> for WorkflowRequestError {
    fn from(error: EngineError) -> Self {
        let message = error.to_string();
        let reason = match error {
            EngineError::Off => WorkflowErrorReason::Off,
            EngineError::NotRegistered { .. } => WorkflowErrorReason::NotFound,
            EngineError::Input { .. }
            | EngineError::NotStartedSo { .. }
            | EngineError::Refused(_) => WorkflowErrorReason::Invalid,
            EngineError::Plan { .. } => WorkflowErrorReason::Failed,
            EngineError::Store(error) => return error.into(),
        };
        refused(reason, message)
    }
}

impl From<QuestionError> for WorkflowRequestError {
    fn from(error: QuestionError) -> Self {
        let message = error.to_string();
        let (reason, decided) = match error {
            QuestionError::Store(error) => return error.into(),
            QuestionError::NotAsked { .. } => (WorkflowErrorReason::NotFound, None),
            QuestionError::Decided { decided, .. } => (WorkflowErrorReason::Decided, decided),
            QuestionError::Stale { .. } => (WorkflowErrorReason::Stale, None),
            QuestionError::AgentRefused
            | QuestionError::NotPermitted
            | QuestionError::InvalidChoice { .. }
            | QuestionError::ReasonRequired { .. }
            | QuestionError::Outdated(_) => (WorkflowErrorReason::Invalid, None),
        };
        WorkflowRequestError {
            decision: decided.as_ref().and_then(decision).map(Box::new),
            ..refused(reason, message)
        }
    }
}

impl From<RemoveError> for WorkflowRequestError {
    fn from(error: RemoveError) -> Self {
        let message = error.to_string();
        let reason = match error {
            RemoveError::Store(error) => return error.into(),
            RemoveError::NotMade { .. } => WorkflowErrorReason::NotFound,
            RemoveError::Held(_) => WorkflowErrorReason::Failed,
            RemoveError::Needed { .. }
            | RemoveError::NoProject(_)
            | RemoveError::Busy { .. }
            | RemoveError::ProjectInside { .. }
            | RemoveError::Kept { .. } => WorkflowErrorReason::Kept,
            RemoveError::Git { path, .. } => {
                tracing::warn!(
                    error = message,
                    "a workflow's worktree could not be removed"
                );
                return failed(format!(
                    "Git could not check or remove the worktree {path}, so tern left it. Try \
                     again, and look at it with Git if it keeps happening."
                ));
            }
        };
        refused(reason, message)
    }
}
