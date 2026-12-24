//! The agents of a run's steps: the one its plan gives each, and the one a person gave a step
//! instead, kept in tern's column `tern_agents_json` of `workflow_runs`. The inputs the run was
//! started with stay as they are, since several steps can read one of them, so a step that has run
//! goes on showing the agent it ran on whatever the steps after it are given.
//!
//! - A step takes another agent while it has not started: the run has not come to it, or it waits
//!   for the first place it asks for. A step at work, one that waits to be tried again and one that
//!   completed keep theirs ([`Lock`]).
//! - A step that failed or was interrupted takes another one only as a person has it tried again
//!   with it ([`When::Again`]), such as after its provider reached a usage limit. That resumes the
//!   run in the same transaction.
//! - A change names the agent it was made from, and is refused when the step has another since. The
//!   changes of one request are all made or none is.
//! - A change checks its steps in the transaction that saves it, and a step reads its agent in the
//!   one it begins in ([`WorkflowStore::step_begun`]). So either the change comes first and the
//!   step works with the new agent, or the step begins first and the change is refused.
//! - A step that works through a list takes another agent for all of its workers until the list is
//!   there. From then on each worker is changed by itself ([`Assigned::given_to`]).
//! - A thread belongs to one agent. A step given another one leaves the thread it worked in before,
//!   and does not go on in the thread of a step that another agent did ([`Assigned::apply`]). It
//!   starts a thread of its own, in the same worktree when its plan names one.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::sync::Arc;

use rusqlite::{OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tern_server_threads::turns::selection::selections_equal;

use super::agent::{self, MODEL_SELECTION, RUNTIME_MODE, THREAD};
use super::engine::{Engine, EngineError, StepCall};
use super::plan::{Input, Plan, PlanStep};
use super::questions::{Person, by};
use super::store::{self, Json, StoreError, WorkflowStore, live, resume};
use super::{Run, RunStatus, Step, StepKind, StepStatus};

/// The format this version writes and reads, kept beside the agents so a later one can tell the
/// two apart.
const FORMAT: u64 = 1;

/// The agents a person gave steps of a run, by step.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Assigned(BTreeMap<String, Assignment>);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Assignment {
    /// The provider instance, the model and its options. `None` when the step went back to the
    /// agent its plan gives it after it had worked with another, or as a worker of a step that was
    /// given one.
    model_selection: Option<Value>,
    by: Value,
    at: String,
    /// The thread the step worked in with the agent it had before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    left_thread_id: Option<String>,
}

/// Whether both are the same agent, as a thread's own is compared, or neither is known.
fn same(one: Option<&Value>, other: Option<&Value>) -> bool {
    match (one, other) {
        (Some(one), Some(other)) => selections_equal(one, other),
        (None, None) => true,
        _ => false,
    }
}

impl Assigned {
    /// The agent a person gave the step, if one did.
    pub(super) fn given(&self, step: &str) -> Option<&Value> {
        self.0.get(step)?.model_selection.as_ref()
    }

    /// The same for a step that may be a worker `of` another, which has the agent that one was
    /// given until somebody changes its own.
    fn given_to(&self, step: &str, of: Option<&str>) -> Option<&Value> {
        let whose = match of {
            Some(of) if !self.0.contains_key(step) => of,
            _ => step,
        };
        self.given(whose)
    }

    /// Has the step of `call` done by the agent a person gave it, where one did, and in a thread
    /// of that agent's own. Done twice, it changes nothing more.
    pub(super) fn apply(&self, call: &mut StepCall, planned: &Planned) {
        let agent = self.given_to(&call.step, planned.worker_of.as_deref());
        let agent = agent.or(planned.agent.as_ref());
        if let Some(agent) = agent {
            call.input.insert(MODEL_SELECTION.to_owned(), agent.clone());
        }
        if let Some((of, theirs)) = &planned.goes_on
            && !same(agent, self.given(of).or(theirs.as_ref()))
        {
            call.input.shift_remove(THREAD);
        }
        let left = self.0.get(&call.step);
        let left = left.and_then(|given| given.left_thread_id.as_ref());
        if left.is_some() && call.thread.as_ref().map(|thread| &thread.thread_id) == left {
            call.left = call.thread.take();
        }
    }

    fn encode(&self) -> String {
        json!({ "format": FORMAT, "steps": self.0 }).to_string()
    }
}

/// What a plan says of the agent of a step about to begin, which a person may have changed.
#[derive(Debug, Clone, Default)]
pub(super) struct Planned {
    agent: Option<Value>,
    /// The step whose thread it goes on in, with the agent of that one.
    goes_on: Option<(String, Option<Value>)>,
    /// The step it is a worker of.
    worker_of: Option<String>,
}

impl Planned {
    pub(super) fn of(
        plan: &Plan,
        step: &PlanStep,
        input: &Value,
        outputs: &HashMap<String, Value>,
    ) -> Self {
        let earlier = agent::continued(step).and_then(|of| plan.step(of));
        Self {
            agent: planned(step, input, outputs),
            goes_on: earlier.map(|of| (of.id.clone(), planned(of, input, outputs))),
            worker_of: worker_of(step).map(str::to_owned),
        }
    }
}

/// The step it is a worker of, if it is one.
fn worker_of(step: &PlanStep) -> Option<&str> {
    step.worker.as_ref().map(|worker| worker.of.as_str())
}

/// The input that says which agent does the step. `None` for a step no agent does.
fn names_agent(step: &PlanStep) -> Option<&Input> {
    let mut inputs = step.inputs.iter();
    inputs.find(|input| step.kind == StepKind::Agent && input.name == MODEL_SELECTION)
}

/// The agent the plan gives the step, once that is known.
fn planned(step: &PlanStep, input: &Value, outputs: &HashMap<String, Value>) -> Option<Value> {
    names_agent(step)?.from.resolve(input, outputs).ok()
}

/// The agents of a run's steps, as far as its `input` and the `outputs` of its completed steps
/// tell.
#[derive(Clone, Copy)]
pub(super) struct Agents<'a> {
    pub(super) plan: &'a Plan,
    pub(super) input: &'a Value,
    pub(super) outputs: &'a HashMap<String, Value>,
    pub(super) assigned: &'a Assigned,
}

impl Agents<'_> {
    /// The agent that does the step, or did.
    pub(super) fn of(&self, step: &PlanStep) -> Option<Value> {
        let given = names_agent(step);
        let given = given.and_then(|_| self.assigned.given_to(&step.id, worker_of(step)));
        let given = given.cloned();
        given.or_else(|| planned(step, self.input, self.outputs))
    }

    /// The model of the step `id`, by its slug.
    pub(super) fn model(&self, id: &str) -> Option<String> {
        let agent = self.of(self.plan.step(id)?)?;
        agent["model"].as_str().map(str::to_owned)
    }
}

/// Why a step keeps the agent it has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lock {
    Running,
    Completed,
    /// It has started before, and waits for a place to go on.
    Retrying,
    /// It failed or was interrupted, so it takes another agent only as it is tried again.
    Failed,
    /// Its run has ended.
    Ended,
}

/// Why the step an agent does keeps the one it has, in a run that is `status`. `None` while it has
/// not started. `record` is what the run has of it, once the run has come to it.
pub(super) fn lock(status: RunStatus, record: Option<&Step>) -> Option<Lock> {
    if status.has_ended() {
        return Some(Lock::Ended);
    }
    let record = record?;
    match record.status {
        StepStatus::Queued if record.attempts == 0 => None,
        StepStatus::Queued => Some(Lock::Retrying),
        StepStatus::Running => Some(Lock::Running),
        StepStatus::Completed => Some(Lock::Completed),
        StepStatus::Failed | StepStatus::Interrupted => Some(Lock::Failed),
    }
}

/// Whether [`lock`] can apply to the step: an agent does it, and its plan says which.
pub(super) fn has_agent(step: &PlanStep) -> bool {
    names_agent(step).is_some()
}

/// Another agent for a step.
#[derive(Debug, Clone, PartialEq)]
pub struct AgentChange {
    pub step: String,
    /// The agent it had when the person chose. `None` when that was not known yet.
    pub expected: Option<Value>,
    /// `None` for the one its plan gives it.
    pub agent: Option<Value>,
}

/// When a changed step works with its new agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum When {
    /// Once the run comes to it, or it gets its first place.
    Ahead,
    /// Again, now: it failed or was interrupted, and its paused run goes on.
    Again,
}

/// What a step asks of the agent that does it.
#[derive(Debug, Clone, PartialEq)]
pub struct Needs {
    /// `None` while an earlier step has yet to decide it.
    pub runtime_mode: Option<String>,
    /// The agent it has now.
    pub agent: Option<Value>,
}

/// Why the agents of a run's steps stayed as they were.
#[derive(Debug)]
pub enum AgentError {
    Engine(EngineError),
    /// The request names no step.
    NoSteps,
    /// The request names the step twice.
    Twice(String),
    /// No agent does the step.
    NoAgent(String),
    /// The step has started, so it keeps its agent.
    Started {
        step: String,
        lock: Lock,
    },
    /// The step was to be tried again, but its run goes on already.
    GoesOn(String),
    /// The step was to be tried again, but has not started.
    NotStarted(String),
    /// The step has another agent than the person saw.
    Stale(String),
    /// The step works through a list that is there by now, so its workers have agents instead.
    Unfolded(String),
}

impl fmt::Display for AgentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Engine(error) => error.fmt(f),
            Self::NoSteps => f.write_str("Name at least one step to give another agent."),
            Self::Twice(step) => write!(
                f,
                "Step {step} is named twice, so nothing changed. Name each step once."
            ),
            Self::NoAgent(step) => write!(
                f,
                "No agent works on step {step}, so nothing changed. Pick a step an agent does."
            ),
            Self::Started { step, lock } => {
                let why = match lock {
                    Lock::Running => "is running. Wait until it ends, or cancel the run",
                    Lock::Completed => "has completed. Change a step that has not started",
                    Lock::Retrying => {
                        "waits to go on with the agent it started with. Wait until it ends, or \
                         cancel the run"
                    }
                    Lock::Failed => {
                        "has started and did not finish. Retry it with another agent instead"
                    }
                    Lock::Ended => "is of a run that has ended. Start a new run",
                };
                write!(f, "The agent did not change, because step {step} {why}.")
            }
            Self::GoesOn(step) => write!(
                f,
                "The run goes on already, so step {step} is tried again with the agent it has. \
                 Reload the run to see how it stands."
            ),
            Self::NotStarted(step) => write!(
                f,
                "Step {step} has not started, so there is nothing to retry. Change its agent \
                 instead."
            ),
            Self::Stale(step) => write!(
                f,
                "The agent of step {step} was changed since this one was read, so nothing \
                 changed. Reload the run and choose again."
            ),
            Self::Unfolded(step) => write!(
                f,
                "Step {step} has become a step for each item of its list, so nothing changed. \
                 Reload the run and choose for those."
            ),
        }
    }
}

impl std::error::Error for AgentError {}

impl From<EngineError> for AgentError {
    fn from(error: EngineError) -> Self {
        Self::Engine(error)
    }
}

impl From<StoreError> for AgentError {
    fn from(error: StoreError) -> Self {
        Self::Engine(error.into())
    }
}

impl From<rusqlite::Error> for AgentError {
    fn from(error: rusqlite::Error) -> Self {
        StoreError::from(error).into()
    }
}

/// The agents a person gave steps of the run, in `transaction`.
pub(super) fn read(transaction: &Transaction<'_>, run_id: &str) -> Result<Assigned, StoreError> {
    let kept: Option<Option<Json>> = transaction
        .prepare_cached("SELECT tern_agents_json FROM workflow_runs WHERE run_id = ?1")?
        .query_row([run_id], |row| row.get(0))
        .optional()?;
    let Some(Json(mut kept)) = kept.flatten() else {
        return Ok(Assigned::default());
    };
    let unreadable = |what: String| {
        StoreError::Unreadable(format!(
            "the agents given to steps of workflow run {run_id} {what}"
        ))
    };
    if kept["format"].as_u64() != Some(FORMAT) {
        return Err(unreadable(format!("are in format {}", kept["format"])));
    }
    serde_json::from_value(kept["steps"].take())
        .map(Assigned)
        .map_err(|error| unreadable(format!("do not parse: {error}")))
}

/// A run that has not ended, with all a change of its steps' agents is checked against.
struct Standing {
    run: Run,
    steps: Vec<Step>,
    outputs: HashMap<String, Value>,
    assigned: Assigned,
}

impl Standing {
    /// The run, and the `plan` it follows with the steps it has by now.
    fn read(
        transaction: &Transaction<'_>,
        run_id: &str,
        plan: &Plan,
    ) -> Result<(Self, Plan), StoreError> {
        live(transaction, run_id)?;
        let run = store::run(transaction, run_id)?;
        let outputs = store::checkpoints(transaction, run_id)?.into_iter();
        let mut outputs = outputs
            .map(|(step, checkpoint)| (step, checkpoint.output))
            .collect();
        let plan = plan.clone().unfolded(&mut outputs);
        let standing = Self {
            run: run.ok_or_else(|| StoreError::NoRun(run_id.to_owned()))?,
            steps: store::steps(transaction, run_id)?,
            outputs,
            assigned: read(transaction, run_id)?,
        };
        Ok((standing, plan))
    }

    fn record(&self, step: &str) -> Option<&Step> {
        self.steps.iter().find(|record| record.name == step)
    }

    fn agents<'a>(&'a self, plan: &'a Plan) -> Agents<'a> {
        Agents {
            plan,
            input: &self.run.input,
            outputs: &self.outputs,
            assigned: &self.assigned,
        }
    }

    /// Checks that every change can be made, and returns the step of each with what it needs.
    fn check<'a>(
        &self,
        plan: &'a Plan,
        changes: &[AgentChange],
        when: When,
    ) -> Result<Vec<(&'a PlanStep, Needs)>, AgentError> {
        if changes.is_empty() {
            return Err(AgentError::NoSteps);
        }
        let mut named = HashSet::new();
        if let Some(twice) = changes.iter().find(|change| !named.insert(&change.step)) {
            return Err(AgentError::Twice(twice.step.clone()));
        }
        let checked = changes.iter();
        checked
            .map(|change| self.check_one(plan, change, when))
            .collect()
    }

    fn check_one<'a>(
        &self,
        plan: &'a Plan,
        change: &AgentChange,
        when: When,
    ) -> Result<(&'a PlanStep, Needs), AgentError> {
        let name = || change.step.clone();
        let step = plan.step(&change.step).ok_or_else(|| StoreError::NoStep {
            run_id: self.run.summary.id.clone(),
            step: name(),
        })?;
        if !has_agent(step) {
            return Err(AgentError::NoAgent(name()));
        }
        if step
            .each
            .as_ref()
            .is_some_and(|each| each.workers.is_some())
        {
            return Err(AgentError::Unfolded(name()));
        }
        let status = self.run.summary.status;
        match (when, lock(status, self.record(&step.id))) {
            (When::Ahead, None) => {}
            (When::Again, None) => return Err(AgentError::NotStarted(name())),
            (When::Again, Some(Lock::Failed)) if status == RunStatus::Paused => {}
            // Resumed since it failed, or not paused for that yet.
            (When::Again, Some(Lock::Failed)) => return Err(AgentError::GoesOn(name())),
            (_, Some(lock)) => return Err(AgentError::Started { step: name(), lock }),
        }
        let agent = self.agents(plan).of(step);
        if !same(agent.as_ref(), change.expected.as_ref()) {
            return Err(AgentError::Stale(name()));
        }
        let mode = step.inputs.iter().find(|input| input.name == RUNTIME_MODE);
        let mode = mode.map(|mode| mode.from.resolve(&self.run.input, &self.outputs));
        let runtime_mode = match mode {
            Some(Ok(Value::String(mode))) => Some(mode),
            _ => None,
        };
        let needs = Needs {
            runtime_mode,
            agent,
        };
        Ok((step, needs))
    }
}

impl WorkflowStore {
    /// The agents a person gave steps of the run.
    pub(super) fn assigned(&self, run_id: &str) -> Result<Assigned, StoreError> {
        self.snapshot(|transaction| read(transaction, run_id))
    }

    /// Checks `changes` to a run that follows `plan`, and returns what the step of each needs of
    /// the agent that does it. Another change or the step itself can still come first.
    fn agents_checked(
        &self,
        run_id: &str,
        plan: &Plan,
        changes: &[AgentChange],
        when: When,
    ) -> Result<Vec<Needs>, AgentError> {
        self.snapshot(|transaction| {
            let (standing, plan) = Standing::read(transaction, run_id, plan)?;
            let checked = standing.check(&plan, changes, when)?;
            Ok(checked.into_iter().map(|(_, needs)| needs).collect())
        })
    }

    /// Gives the steps of a run that follows `plan` the agents `changes` names, all of them or
    /// none, in the transaction that finds they can take them. A step tried again leaves the
    /// thread its earlier agent worked in, and its run is resumed.
    fn agents_changed(
        &self,
        run_id: &str,
        plan: &Plan,
        changes: &[AgentChange],
        when: When,
        who: &Person,
    ) -> Result<(), AgentError> {
        let at = self.stamp();
        self.write(|transaction| {
            let (standing, plan) = Standing::read(transaction, run_id, plan)?;
            let checked = standing.check(&plan, changes, when)?;
            let mut assigned = standing.assigned.clone();
            for (change, (step, needs)) in changes.iter().zip(checked) {
                let agent = change.agent.clone();
                let next = agent
                    .clone()
                    .or_else(|| planned(step, &standing.run.input, &standing.outputs));
                let left_thread_id = if same(needs.agent.as_ref(), next.as_ref()) {
                    let before = assigned.0.get(&step.id);
                    before.and_then(|before| before.left_thread_id.clone())
                } else {
                    let thread = standing.record(&step.id);
                    let thread = thread.and_then(|record| record.thread.as_ref());
                    thread.map(|thread| thread.thread_id.clone())
                };
                // A worker whose step was given another agent goes back to its plan's only by
                // saying so itself.
                let inherits = worker_of(step).is_some_and(|of| assigned.0.contains_key(of));
                if agent.is_none() && left_thread_id.is_none() && !inherits {
                    assigned.0.remove(&step.id);
                    continue;
                }
                let assignment = Assignment {
                    model_selection: agent,
                    by: by(who),
                    at: at.clone(),
                    left_thread_id,
                };
                assigned.0.insert(step.id.clone(), assignment);
            }
            // When the run last changed stays as it is: a pause that ends by itself is counted
            // from it.
            transaction
                .prepare_cached("UPDATE workflow_runs SET tern_agents_json = ?2 WHERE run_id = ?1")?
                .execute(params![run_id, assigned.encode()])?;
            if when == When::Again {
                resume(transaction, run_id, None, &at)?;
            }
            Ok(())
        })
    }
}

impl Engine {
    /// The plan the run follows.
    async fn plan_of(&self, run_id: &str) -> Result<Plan, EngineError> {
        let id = run_id.to_owned();
        let run = self.store().blocking(move |store| store.run(&id)).await?;
        let run = run.ok_or_else(|| StoreError::NoRun(run_id.to_owned()))?;
        self.plan(&run)
    }

    /// Checks `changes` of a run's agents without making them, and returns what the step of each
    /// needs of its agent.
    pub async fn check_agents(
        &self,
        run_id: &str,
        changes: Vec<AgentChange>,
        when: When,
    ) -> Result<Vec<Needs>, AgentError> {
        let plan = self.plan_of(run_id).await?;
        let id = run_id.to_owned();
        self.store()
            .blocking_with(move |store| store.agents_checked(&id, &plan, &changes, when))
            .await
    }

    /// Gives steps of a run other agents, as `who` chose: all of the `changes` are made or none
    /// is. With [`When::Again`], the run goes on and tries the steps again.
    pub async fn change_agents(
        self: &Arc<Self>,
        run_id: &str,
        changes: Vec<AgentChange>,
        when: When,
        who: Person,
    ) -> Result<(), AgentError> {
        if when == When::Again && !self.enabled() {
            return Err(EngineError::Off.into());
        }
        let plan = self.plan_of(run_id).await?;
        let id = run_id.to_owned();
        self.store()
            .blocking_with(move |store| store.agents_changed(&id, &plan, &changes, when, &who))
            .await?;
        if when == When::Again {
            self.drive(run_id.to_owned());
        }
        Ok(())
    }
}
