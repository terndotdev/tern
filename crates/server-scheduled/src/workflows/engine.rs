//! Carries out workflow runs, as upstream's `workflows/WorkflowEngine.ts` does on Effect's engine,
//! from the records in [`super::store`].
//!
//! - A run follows the plan its template version builds from the run's inputs, and keeps that
//!   version: a run resumed after tern was updated still follows the plan it started with, and a
//!   run whose version this tern lacks pauses and says what to do.
//! - The engine drives each run on its own task, and never two tasks for one run, so however many
//!   resumes arrive at once, a step runs once. Branches run side by side, each at its own step,
//!   and their join starts once all of them have got there. A completed step's checkpoint holds
//!   its output, and a run picked up again walks past it.
//! - A step that was running when the server stopped is asked about first. An internal step marked
//!   retryable runs again; any other, whose outcome the [`Executor`] cannot establish, is
//!   interrupted, and the run waits for a person.
//! - A failed retryable step pauses the run, which is resumed by itself after upstream's rests
//!   ([`RESUME_AFTER`]), and waits for a person once they are used up. Any other failure waits
//!   for a person at once. The steps beside it finish and keep their outputs, and the resume runs
//!   only what did not complete.
//! - A step whose [`pools`] are full waits in line and lets go of the run, which goes on once the
//!   step is given its place. How many agent steps work at once is the user's setting
//!   ([`Engine::set_agent_limit`]).
//! - An ask step opens its question and lets go of the run, which waits until a person answers
//!   or withdraws it ([`super::questions`]); the answer is the step's checkpoint, and the run goes
//!   on from it however many restarts come between. Branches beside it go on meanwhile.
//! - A wait step lets go of the run too, until what it waits for outside the server has come about
//!   ([`super::waits`]).
//! - The saved schedules of templates start runs by themselves ([`super::triggers`]), which each
//!   sweep looks at, as upstream's does. What comes up on GitHub does so too.
//! - Turned off, the engine starts nothing: a run lets the steps it is running finish, then
//!   pauses. Existing runs are kept as they are, and their questions can still be answered.
//! - The user's settings can confirm a pull request in a person's place ([`super::autonomy`]).
//!
//! Plans come only from tern's own templates ([`Templates`]) and from the definitions a person
//! approved ([`super::definitions`]), which a run keeps whole from its start. Their steps name
//! built-in operations the [`Executor`] performs: nothing a client sends is run as a command or a
//! script.

use std::borrow::Cow;
use std::collections::HashMap;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use jiff::{SignedDuration, Timestamp};
use serde_json::{Map, Value};
use tern_protocol::server::WorkflowAutonomy;
use tern_server_workflow_model::github::{GitHub, Unread};
use tern_server_workflow_model::pull_request::{Seen, Watch};
use tokio::sync::{Notify, watch};
use tokio::task::{self, JoinSet};

use super::agents::{Agents, Assigned, Planned};
use super::autonomy;
use super::coordinators::Refused;
use super::definitions::{self, Defined, Folder};
use super::plan::{Ask, End, Next, Plan, PlanError, PlanStep, Pool, kind_of};
use super::pools::{self, Beginning, Begun};
use super::questions::{self, Answer, Question, QuestionError, Respondent};
use super::store::{StoreError, WorkflowStore};
use super::templates;
use super::{NewRun, Outcome, Run, RunStatus, RunSummary, Step, StepKind, StepStatus, StepThread};

/// How long a run paused by a failing retryable step rests before it is resumed by itself, per
/// pause in a row: upstream's `DEFAULT_RESUME_AFTER`.
pub const RESUME_AFTER: [Duration; 3] = [
    Duration::from_secs(5 * 60),
    Duration::from_secs(20 * 60),
    Duration::from_secs(80 * 60),
];

/// How often the runner looks for runs to resume (`SWEEP_EVERY`).
const SWEEP_EVERY: Duration = Duration::from_secs(15);

pub(super) const PAUSED_BY_YOU: &str = "Paused by you. Resume the run to go on.";
const CANCELLED_BY_YOU: &str = "Cancelled by you.";
pub(super) const TURNED_OFF: &str = "Workflows were turned off, so the run paused after the step it was \
     running. Turn workflows on and resume the run to go on.";

pub type Boxed<T> = Pin<Box<dyn Future<Output = T> + Send>>;

/// Builds a run's plan from its inputs. `Err` says what is wrong with them, for the person who gave
/// them.
pub type PlanOf = Arc<dyn Fn(&Value) -> Result<Plan, String> + Send + Sync>;

/// One version of a workflow, tern's own or a definition's: what a person gives it, and what builds
/// a run's plan from that.
#[derive(Clone)]
pub struct Template {
    pub workflow: String,
    pub version: u32,
    /// Every input a client may start it with, each checked before a run starts
    /// ([`super::requests`]).
    pub parameters: Vec<Parameter>,
    pub plan: PlanOf,
    /// What the definition it was compiled from says of it; `None` for one of tern's own.
    pub defined: Option<Defined>,
}

impl Template {
    /// One of tern's own, which a person or a schedule can start.
    pub fn new(
        workflow: &str,
        version: u32,
        parameters: &[Parameter],
        plan: impl Fn(&Value) -> Result<Plan, String> + Send + Sync + 'static,
    ) -> Self {
        Self {
            workflow: workflow.to_owned(),
            version,
            parameters: parameters.to_vec(),
            plan: Arc::new(plan),
            defined: None,
        }
    }

    /// The plan of a run started with `input`, checked.
    pub fn plan(&self, input: &Value) -> Result<Plan, EngineError> {
        let plan = (self.plan)(input).map_err(|why| EngineError::Input {
            workflow: self.workflow.clone(),
            why,
        })?;
        plan.validate().map_err(|error| EngineError::Plan {
            workflow: self.workflow.clone(),
            version: self.version,
            error,
        })?;
        Ok(plan)
    }

    /// Whether `by` may start its runs, as its definition says.
    pub(super) fn startable(&self, by: Start) -> Result<(), EngineError> {
        let starts = match &self.defined {
            Some(defined) => defined.starts.contains(&by),
            // None of tern's own takes the text of an issue.
            None => by != Start::Github,
        };
        starts
            .then_some(())
            .ok_or_else(|| EngineError::NotStartedSo {
                workflow: self.workflow.clone(),
                by,
            })
    }
}

/// What starts a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Start {
    /// Someone who asks for it.
    Manual,
    /// A schedule a person saved ([`super::triggers`]).
    Schedule,
    /// An issue or a pull request that a trigger a person saved looks for.
    Github,
}

/// One of the inputs a person gives a template.
#[derive(Debug, Clone, PartialEq)]
pub struct Parameter {
    pub name: Cow<'static, str>,
    pub kind: ParameterKind,
    pub required: bool,
    /// What it is when a start leaves it out, such as the agent a definition gives a role.
    pub default: Option<Value>,
    /// For the person who fills it in.
    pub description: Option<String>,
}

impl Parameter {
    pub const fn new(name: &'static str, kind: ParameterKind, required: bool) -> Self {
        Self {
            name: Cow::Borrowed(name),
            kind,
            required,
            default: None,
            description: None,
        }
    }
}

/// What an input of a template is. None is a path, a command or a plan: what a run does follows
/// from its template alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParameterKind {
    /// The id of a project of this server.
    Project,
    /// A provider instance of this server, its model and the options chosen for it.
    Model,
    /// As `Model`, and when a start leaves it out, the model new threads of its project take,
    /// which the run then keeps. The template declares its project before it.
    ProjectModel,
    /// Words, of at most `limit` UTF-16 units, as upstream counts them.
    Text { limit: usize },
}

/// The templates a server carries out: tern's own, each workflow at every version it still has runs
/// of, and the folder with the definitions people and agents write.
pub struct Templates {
    own: Vec<Template>,
    pub(super) drafts: Option<Folder>,
}

impl Templates {
    pub fn new(templates: Vec<Template>) -> Self {
        Self {
            own: templates,
            drafts: None,
        }
    }

    /// The same, with the definitions in `folder`, which is made once one is saved there.
    pub fn with_definitions(self, folder: PathBuf) -> Self {
        Self {
            drafts: Some(Folder::new(folder)),
            ..self
        }
    }

    /// tern's own templates ([`templates`]).
    pub fn builtin() -> Self {
        Self::new(templates::builtin())
    }

    /// tern's own, in the order clients list them.
    pub fn iter(&self) -> impl Iterator<Item = &Template> {
        self.own.iter()
    }

    pub(super) fn find(&self, workflow: &str, version: u32) -> Option<&Template> {
        self.own
            .iter()
            .find(|template| template.workflow == workflow && template.version == version)
    }

    fn versions(&self, workflow: &str) -> Vec<u32> {
        let mut versions: Vec<u32> = self
            .own
            .iter()
            .filter(|template| template.workflow == workflow)
            .map(|template| template.version)
            .collect();
        versions.sort_unstable();
        versions
    }
}

/// A step's attempt, as the [`Executor`] performs it.
#[derive(Debug, Clone, PartialEq)]
pub struct StepCall {
    pub run_id: String,
    pub step: String,
    pub kind: StepKind,
    /// The built-in operation the plan names.
    pub operation: String,
    pub attempt: u32,
    /// The step's inputs by name, each of the type the plan declares.
    pub input: Map<String, Value>,
    /// The run's worktree the plan has the step work in.
    pub worktree: Option<String>,
    /// The thread an earlier attempt worked in, where a retry goes on.
    pub thread: Option<StepThread>,
    /// The thread an earlier attempt worked in with another agent, which this one leaves
    /// ([`super::agents`]).
    pub left: Option<StepThread>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum StepOutcome {
    /// `said` is what an agent said in closing, when its output is data and not that reply.
    Done {
        output: Value,
        said: Option<String>,
    },
    Failed(String),
    /// It acted outside the server, and how that ended cannot be established.
    Unknown(String),
}

/// What became of an attempt the server lost sight of.
#[derive(Debug, Clone, PartialEq)]
pub enum Recovery {
    /// It never acted, so it can run again.
    NotStarted,
    Ended(StepOutcome),
}

/// Performs the built-in operations steps name. Several can be under way at once, of one run as of
/// many, and one that is under way when its run is cancelled is dropped.
pub trait Executor: Send + Sync + 'static {
    fn execute(&self, call: StepCall) -> Boxed<StepOutcome>;

    /// How an attempt that was running when the server stopped ended, as far as the executor can
    /// tell. By default it cannot.
    fn recover(&self, call: StepCall) -> Boxed<Recovery> {
        Box::pin(async move {
            Recovery::Ended(StepOutcome::Unknown(format!(
                "the server stopped during attempt {} of step {}, and tern cannot tell whether \
                 it finished.",
                call.attempt, call.step
            )))
        })
    }

    /// Whether `approved`, which a choice of the run's question approves, still is as it was when
    /// the question was asked. `Err` says what changed, or why nobody can tell.
    fn unchanged(&self, _run_id: String, _approved: Value) -> Boxed<Result<(), String>> {
        Box::pin(async {
            Err("tern cannot tell whether what this approves was changed since.".to_owned())
        })
    }

    /// What there is to see now of what a wait step waits for. By default nothing can be read.
    fn look(&self, _watch: Watch) -> Boxed<Result<Seen, Unread>> {
        Box::pin(async {
            Err(Unread {
                why: "tern cannot look at what the step waits for.".to_owned(),
                retry_at: None,
            })
        })
    }

    /// Stops what a step was doing in its thread when its run ended, and nothing else there. Asked
    /// again for the same step after a restart, when it may have nothing left to stop.
    fn stop(&self, _thread: StepThread) -> Boxed<()> {
        Box::pin(async {})
    }
}

/// Why the engine did not do what it was asked.
#[derive(Debug)]
pub enum EngineError {
    /// Workflows are turned off on this server.
    Off,
    NotRegistered {
        workflow: String,
        version: u32,
        /// The versions of the workflow this tern has.
        available: Vec<u32>,
    },
    /// The workflow's definition does not let `by` start it.
    NotStartedSo {
        workflow: String,
        by: Start,
    },
    /// The template refused the run's inputs.
    Input {
        workflow: String,
        why: String,
    },
    /// The template built a plan that cannot run.
    Plan {
        workflow: String,
        version: u32,
        error: PlanError,
    },
    /// An agent asked for what its thread may not do.
    Refused(Refused),
    Store(StoreError),
}

impl std::fmt::Display for EngineError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Off => f.write_str(
                "Workflows are off on this server. Turn them on in tern's Settings > Labs to start \
                 or resume runs.",
            ),
            Self::NotRegistered {
                workflow,
                version,
                available,
            } => {
                write!(
                    f,
                    "This version of tern does not have version {version} of the {workflow} \
                     workflow"
                )?;
                match available.as_slice() {
                    [] => f.write_str("."),
                    [one] => write!(f, "; it has version {one}."),
                    many => write!(
                        f,
                        "; it has versions {}.",
                        many.iter()
                            .map(u32::to_string)
                            .collect::<Vec<_>>()
                            .join(", ")
                    ),
                }
            }
            Self::NotStartedSo {
                workflow,
                by: Start::Manual,
            } => write!(
                f,
                "Only a schedule or GitHub starts the {workflow} workflow, as its definition \
                 says. Save a schedule for it, or change its definition."
            ),
            Self::NotStartedSo {
                workflow,
                by: Start::Schedule,
            } => write!(
                f,
                "No schedule starts the {workflow} workflow, as its definition says. Start it \
                 yourself, or change its definition."
            ),
            Self::NotStartedSo {
                workflow,
                by: Start::Github,
            } => write!(
                f,
                "No issue or pull request on GitHub starts the {workflow} workflow. Only a \
                 definition that you approved can say that one does, with the input its text goes \
                 in."
            ),
            Self::Input { workflow, why } => {
                write!(
                    f,
                    "The {workflow} workflow cannot start with these inputs: {why}"
                )
            }
            Self::Plan {
                workflow,
                version,
                error,
            } => write!(
                f,
                "Version {version} of the {workflow} workflow cannot run, because {error}. \
                 This is a problem in tern: update it, or report the problem."
            ),
            Self::Refused(refused) => refused.fmt(f),
            Self::Store(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for EngineError {}

impl From<rusqlite::Error> for EngineError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Store(error.into())
    }
}

impl From<StoreError> for EngineError {
    fn from(error: StoreError) -> Self {
        Self::Store(error)
    }
}

/// A run being driven: whether it was asked for since it was last looked at, and what tells the
/// drive to look, as its cancel does too.
struct Drive {
    again: bool,
    wake: Arc<Notify>,
}

/// A step's attempt under way.
struct Doing {
    step: PlanStep,
    pools: Vec<Pool>,
    call: StepCall,
    /// What the plan says of its agent.
    agent: Planned,
}

/// A run as its records stand when the engine looks at it, with the plan it follows.
struct Looked {
    run: Run,
    plan: Plan,
    outputs: HashMap<String, Value>,
    steps: Vec<Step>,
    /// The agents a person gave its steps. Until a step begins, a person can still change its own.
    assigned: Assigned,
}

/// The steps of a run under way. Dropped once the run has ended, it stops them.
#[derive(Default)]
struct Work {
    tasks: JoinSet<Recovery>,
    steps: HashMap<task::Id, Doing>,
}

impl Work {
    fn start(&mut self, doing: Doing, ends: impl Future<Output = Recovery> + Send + 'static) {
        let id = self.tasks.spawn(ends).id();
        self.steps.insert(id, doing);
    }
}

/// Lets go of a run's drive however its task ends, a panic included.
struct Reservation<'a> {
    engine: &'a Engine,
    run_id: &'a str,
    released: bool,
}

impl Reservation<'_> {
    /// Lets go unless the run was asked for again while it was driven; `false` to drive it again.
    fn release(&mut self) -> bool {
        let mut drives = self.engine.lock_drives();
        if let Some(drive) = drives.get_mut(self.run_id)
            && drive.again
        {
            drive.again = false;
            return false;
        }
        drives.remove(self.run_id);
        drop(drives);
        self.released = true;
        self.engine.settled.notify_waiters();
        true
    }
}

impl Drop for Reservation<'_> {
    fn drop(&mut self) {
        if !self.released {
            self.engine.lock_drives().remove(self.run_id);
            self.engine.settled.notify_waiters();
        }
    }
}

/// The workflow runs of one server.
pub struct Engine {
    store: Arc<WorkflowStore>,
    templates: Templates,
    executor: Arc<dyn Executor>,
    enabled: watch::Sender<bool>,
    /// What the user lets workflows do by themselves ([`super::autonomy`]).
    pub(super) autonomy: watch::Sender<WorkflowAutonomy>,
    drives: Mutex<HashMap<String, Drive>>,
    /// Told whenever a drive ends.
    settled: Notify,
    /// Where the triggers look for issues and pull requests ([`Engine::follow_github`]).
    pub(super) github: OnceLock<Arc<dyn GitHub>>,
}

impl Engine {
    /// An engine that is off until [`set_enabled`](Self::set_enabled) turns it on.
    pub fn new(
        store: Arc<WorkflowStore>,
        templates: Templates,
        executor: Arc<dyn Executor>,
    ) -> Arc<Self> {
        Arc::new(Self {
            store,
            templates,
            executor,
            enabled: watch::Sender::new(false),
            autonomy: watch::Sender::default(),
            drives: Mutex::default(),
            settled: Notify::new(),
            github: OnceLock::new(),
        })
    }

    pub fn store(&self) -> &Arc<WorkflowStore> {
        &self.store
    }

    pub fn templates(&self) -> &Templates {
        &self.templates
    }

    /// The template of the workflow at that version: one of tern's own, or a definition's that a
    /// person approved.
    pub async fn template(&self, workflow: &str, version: u32) -> Result<Template, EngineError> {
        let Some(name) = definitions::name_of(workflow) else {
            return self.own_template(workflow, version).cloned();
        };
        let name = name.to_owned();
        let approved = self.store.blocking(move |store| {
            store.snapshot(|transaction| definitions::template(transaction, &name, version))
        });
        Ok(approved.await?)
    }

    /// One of tern's own templates, or which versions there are.
    fn own_template(&self, workflow: &str, version: u32) -> Result<&Template, EngineError> {
        self.templates
            .find(workflow, version)
            .ok_or_else(|| EngineError::NotRegistered {
                workflow: workflow.to_owned(),
                version,
                available: self.templates.versions(workflow),
            })
    }

    pub fn enabled(&self) -> bool {
        *self.enabled.borrow()
    }

    /// Wakes when workflows are turned on or off.
    pub(super) fn switched(&self) -> watch::Receiver<bool> {
        self.enabled.subscribe()
    }

    /// Turns workflows on or off. Turned on, the runs a restart or an earlier switch left
    /// unfinished go on; turned off, each run pauses once the step it is running finishes.
    pub fn set_enabled(self: &Arc<Self>, enabled: bool) {
        let was = self.enabled.send_replace(enabled);
        if enabled && !was {
            let engine = self.clone();
            tokio::spawn(async move { engine.sweep_logged().await });
        }
    }

    /// How many agent steps work at once across all runs.
    pub fn agent_limit(&self) -> u32 {
        self.store.agent_limit()
    }

    /// Lets `limit` agent steps work at once across all runs from now on. Raised, the steps in line
    /// for a place start, in the order they asked. Lowered, those at work finish, and none starts
    /// until there is room.
    pub fn set_agent_limit(self: &Arc<Self>, limit: u32) {
        if self.store.set_agent_limit(limit) < limit {
            let engine = self.clone();
            tokio::spawn(async move { engine.hand_out(Vec::new()).await });
        }
    }

    /// Looks for runs to go on with, at GitHub and at what steps wait for, now and every
    /// [`SWEEP_EVERY`], for as long as the engine lives. First it stops what the steps of runs that
    /// have ended still do, which a server that stopped while it cancelled a run left.
    pub fn run(self: &Arc<Self>) {
        let live = self.clone();
        tokio::spawn(async move {
            match live.store.blocking(|store| store.stopped_threads()).await {
                Ok(threads) => live.stop_all(threads).await,
                Err(error) => tracing::warn!(
                    %error,
                    "could not look for the turns of ended workflow runs to stop"
                ),
            }
        });
        let engine = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                let Some(live) = engine.upgrade() else { return };
                live.sweep_logged().await;
                drop(live);
                tokio::time::sleep(SWEEP_EVERY).await;
            }
        });
        let engine = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                let Some(live) = engine.upgrade() else { return };
                if let Err(error) = live.look_at_github().await {
                    tracing::warn!(%error, "could not look for the triggers that watch GitHub");
                }
                drop(live);
                tokio::time::sleep(SWEEP_EVERY).await;
            }
        });
        let engine = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                let Some(live) = engine.upgrade() else { return };
                if let Err(error) = live.look_at_waits().await {
                    tracing::warn!(%error, "could not look for what workflow steps wait for");
                }
                drop(live);
                tokio::time::sleep(SWEEP_EVERY).await;
            }
        });
    }

    /// Starts a run of a template, checking its plan first, or returns the run already started
    /// under its workflow and key. `true` when this call started it.
    pub async fn start(self: &Arc<Self>, run: NewRun) -> Result<(Run, bool), EngineError> {
        if !self.enabled() {
            return Err(EngineError::Off);
        }
        let template = self.template(&run.workflow, run.version).await?;
        template.startable(Start::Manual)?;
        template.plan(&run.input)?;
        let (run, started) = self.store.blocking(move |store| store.start(&run)).await?;
        if started {
            self.drive(run.summary.id.clone());
        }
        Ok((run, started))
    }

    /// Pauses a run for a person: the step it is running finishes, and the next waits for a
    /// resume. `false` when it already was paused.
    pub async fn pause(self: &Arc<Self>, run_id: &str) -> Result<bool, EngineError> {
        Ok(self.paused(run_id, PAUSED_BY_YOU.to_owned(), true).await?)
    }

    /// Resumes a paused run, running its failed or interrupted step again. `false` when it was
    /// not paused.
    pub async fn resume(self: &Arc<Self>, run_id: &str) -> Result<bool, EngineError> {
        if !self.enabled() {
            return Err(EngineError::Off);
        }
        let id = run_id.to_owned();
        let resumed = self
            .store
            .blocking(move |store| store.run_resumed(&id))
            .await?;
        if resumed {
            self.drive(run_id.to_owned());
        }
        Ok(resumed)
    }

    /// Ends a run as cancelled, for good, and stops the step it is running.
    pub async fn cancel(self: &Arc<Self>, run_id: &str) -> Result<(), EngineError> {
        let id = run_id.to_owned();
        let stopped = self
            .store
            .blocking(move |store| {
                store.run_ended(
                    &id,
                    Outcome::Cancelled,
                    Some(CANCELLED_BY_YOU),
                    &Value::Null,
                )
            })
            .await?;
        self.stopped(run_id, stopped).await;
        Ok(())
    }

    /// Stops what a cancelled run was doing in its steps' `threads`, and gives its places to the
    /// next in line.
    pub(super) async fn stopped(self: &Arc<Self>, run_id: &str, threads: Vec<StepThread>) {
        if let Some(drive) = self.lock_drives().get(run_id) {
            drive.wake.notify_one();
        }
        self.stop_all(threads).await;
        // Its places are free once its turns have stopped.
        self.hand_out(Vec::new()).await;
    }

    /// Stops what steps were doing in their `threads`, side by side.
    async fn stop_all(&self, threads: Vec<StepThread>) {
        let mut stops = JoinSet::new();
        for thread in threads {
            stops.spawn(self.executor.stop(thread));
        }
        while stops.join_next().await.is_some() {}
    }

    /// Every open question of a run that has not ended, oldest first.
    pub async fn questions(&self) -> Result<Vec<Question>, StoreError> {
        self.store.blocking(|store| store.questions()).await
    }

    /// Records `who`'s answer to the asking `id` of the run's step's question, and goes on with
    /// the run. Returns the step's output, which says what was answered, by whom and when. A choice
    /// that approves something is refused once that has changed since the question was asked.
    pub async fn answer(
        self: &Arc<Self>,
        run_id: &str,
        step: &str,
        id: &str,
        answer: Answer,
        who: Respondent,
    ) -> Result<Value, QuestionError> {
        questions::person(&who)?;
        let (run, name, asking) = (run_id.to_owned(), step.to_owned(), id.to_owned());
        let choice = answer.choice.clone();
        let approved = self
            .store
            .blocking_with(move |store| store.approved(&run, &name, &asking, &choice))
            .await?;
        if let Some(approved) = approved {
            let unchanged = self.executor.unchanged(run_id.to_owned(), approved);
            unchanged.await.map_err(QuestionError::Outdated)?;
        }
        let (run, name, asking) = (run_id.to_owned(), step.to_owned(), id.to_owned());
        let output = self
            .store
            .blocking_with(move |store| {
                store.question_answered(&run, &name, &asking, &answer, &who)
            })
            .await?;
        self.went_on(run_id);
        Ok(output)
    }

    /// Withdraws the asking `id` of the run's step's question, which ends unanswered: the run
    /// takes the plan's path for that, never one a choice takes. Returns the step's output.
    pub async fn withdraw(
        self: &Arc<Self>,
        run_id: &str,
        step: &str,
        id: &str,
        reason: Option<String>,
        who: Respondent,
    ) -> Result<Value, QuestionError> {
        let (run, name, asking) = (run_id.to_owned(), step.to_owned(), id.to_owned());
        let output = self
            .store
            .blocking_with(move |store| {
                store.question_withdrawn(&run, &name, &asking, reason.as_deref(), &who)
            })
            .await?;
        self.went_on(run_id);
        Ok(output)
    }

    /// Cancels the run that asked the asking `id` of its step's question, as a person deciding
    /// it can: the run ends for good, and nothing its question guards is done.
    pub async fn cancel_asked(
        self: &Arc<Self>,
        run_id: &str,
        step: &str,
        id: &str,
        who: Respondent,
    ) -> Result<(), QuestionError> {
        let (run, name, asking) = (run_id.to_owned(), step.to_owned(), id.to_owned());
        let stopped = self
            .store
            .blocking_with(move |store| {
                store.question_cancelled(&run, &name, &asking, CANCELLED_BY_YOU, &who)
            })
            .await?;
        self.stopped(run_id, stopped).await;
        Ok(())
    }

    /// Goes on with a run whose question was decided or whose wait is over, while workflows are on;
    /// once they are turned on otherwise, as the sweep finds it.
    pub(super) fn went_on(self: &Arc<Self>, run_id: &str) {
        if self.enabled() {
            self.drive(run_id.to_owned());
        }
    }

    /// When a paused run is resumed by itself, if it is.
    pub fn resumes_at(summary: &RunSummary) -> Option<Timestamp> {
        if summary.status != RunStatus::Paused || summary.held {
            return None;
        }
        let rest = RESUME_AFTER.get(usize::try_from(summary.pauses).ok()?.checked_sub(1)?)?;
        let paused: Timestamp = summary.updated_at.parse().ok()?;
        paused
            .checked_add(SignedDuration::try_from(*rest).ok()?)
            .ok()
    }

    /// Goes on with every run that has not ended and is not paused, resumes the paused runs whose
    /// rest is over, gives out the places in pools that are free, among them what a server that
    /// stopped left taken, and starts what the schedules are due for ([`super::triggers`]).
    /// Nothing while workflows are off.
    pub async fn sweep(self: &Arc<Self>) -> Result<(), StoreError> {
        if !self.enabled() {
            return Ok(());
        }
        // Questions past their deadline end unanswered first, so their runs go on below.
        self.store
            .blocking(|store| store.questions_expired())
            .await?;
        let runs = self.store.blocking(|store| store.unfinished()).await?;
        // A step under way keeps its place while its run is paused, but only a run that is driven
        // has one.
        let idle = {
            let drives = self.lock_drives();
            runs.iter()
                .filter(|run| run.summary.status == RunStatus::Paused)
                .map(|run| run.summary.id.clone())
                .filter(|id| !drives.contains_key(id))
                .collect()
        };
        self.hand_out(idle).await;
        let now = self.store.now();
        for run in runs {
            let summary = run.summary;
            if summary.status == RunStatus::Paused {
                if !Self::resumes_at(&summary).is_some_and(|at| at <= now) {
                    continue;
                }
                let rested = summary.clone();
                if !self
                    .store
                    .blocking(move |store| store.run_rested(&rested))
                    .await?
                {
                    continue;
                }
            }
            self.drive(summary.id);
        }
        self.fire_triggers().await
    }

    async fn sweep_logged(self: &Arc<Self>) {
        if let Err(error) = self.sweep().await {
            tracing::warn!(%error, "could not look for workflow runs to go on with");
        }
    }

    /// Gives the places in pools that are free to the next in line, and goes on with their runs.
    /// Nothing of the `idle` runs is under way. While workflows are off, the places wait for the
    /// sweep that follows turning them on.
    pub(super) async fn hand_out(self: &Arc<Self>, idle: Vec<String>) {
        if !self.enabled() {
            return;
        }
        match self
            .store
            .blocking(move |store| store.places_given(&idle))
            .await
        {
            Ok(given) => self.go_on(given),
            Err(error) => tracing::warn!(
                %error,
                "could not give out the free places for workflow steps; the next sweep tries again"
            ),
        }
    }

    /// Goes on with the runs of the steps given a place.
    fn go_on(self: &Arc<Self>, given: Vec<pools::Given>) {
        for (run_id, _) in given {
            self.drive(run_id);
        }
    }

    fn lock_drives(&self) -> std::sync::MutexGuard<'_, HashMap<String, Drive>> {
        self.drives
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    /// Drives the run on a task of its own, unless one already does: that one then looks at the
    /// run again.
    pub(super) fn drive(self: &Arc<Self>, run_id: String) {
        let wake = {
            let mut drives = self.lock_drives();
            if let Some(drive) = drives.get_mut(&run_id) {
                drive.again = true;
                drive.wake.notify_one();
                return;
            }
            let wake = Arc::new(Notify::new());
            drives.insert(
                run_id.clone(),
                Drive {
                    again: false,
                    wake: wake.clone(),
                },
            );
            wake
        };
        let engine = self.clone();
        tokio::spawn(async move {
            let mut reservation = Reservation {
                engine: &engine,
                run_id: &run_id,
                released: false,
            };
            loop {
                engine.carry_on(&run_id, &wake).await;
                if reservation.release() {
                    break;
                }
            }
        });
    }

    /// Carries the run on until it is over, or until it waits for something that drives it again:
    /// an answer, a place in a pool, a resume or a sweep. Every step that can start does, beside
    /// the ones under way.
    async fn carry_on(self: &Arc<Self>, run_id: &str, wake: &Notify) {
        let mut work = Work::default();
        loop {
            self.looking(run_id);
            match self.look(run_id, &mut work).await {
                Ok(true) => return,
                Ok(false) => {}
                Err(error) => stuck(run_id, &error),
            }
            // Until something changes what the run can do. A step whose outcome could not be
            // recorded changes nothing: a sweep looks for it.
            loop {
                if work.tasks.is_empty() {
                    return;
                }
                tokio::select! {
                    () = wake.notified() => break,
                    Some(ended) = work.tasks.join_next_with_id() => {
                        match self.ended(&mut work, ended).await {
                            Ok(()) => break,
                            Err(error) => stuck(run_id, &error),
                        }
                    }
                }
            }
        }
    }

    /// The run is about to be looked at, so what asked for that before now is seen.
    fn looking(&self, run_id: &str) {
        if let Some(drive) = self.lock_drives().get_mut(run_id) {
            drive.again = false;
        }
    }

    /// The run's plan, checked: built from the definition the run keeps, whatever became of that
    /// since, or by the version of tern's own template it started with.
    pub(super) fn plan(&self, run: &Run) -> Result<Plan, EngineError> {
        let (workflow, version) = (&run.summary.workflow, run.summary.version);
        match &run.definition {
            Some(kept) => kept.template(workflow, version)?.plan(&run.input),
            None => self.own_template(workflow, version)?.plan(&run.input),
        }
    }

    /// Pauses the run, whose steps that have not started let others have their places. `false`
    /// when it already was paused.
    pub(super) async fn paused(
        self: &Arc<Self>,
        run_id: &str,
        detail: String,
        held: bool,
    ) -> Result<bool, StoreError> {
        let id = run_id.to_owned();
        let paused = self
            .store
            .blocking(move |store| store.run_paused(&id, &detail, held))
            .await?;
        self.hand_out(Vec::new()).await;
        Ok(paused)
    }

    /// Looks at the run as it is recorded and starts every step that can start. `true` once the
    /// run has ended, when nothing of it goes on, whatever is still under way.
    async fn look(self: &Arc<Self>, run_id: &str, work: &mut Work) -> Result<bool, StoreError> {
        let id = run_id.to_owned();
        let found = self
            .store
            .blocking(move |store| {
                let Some(run) = store.run(&id)? else {
                    return Ok(None);
                };
                let steps = store.steps(&id)?;
                Ok(Some((
                    run,
                    store.checkpoints(&id)?,
                    steps,
                    store.assigned(&id)?,
                )))
            })
            .await?;
        let Some((run, checkpoints, steps, assigned)) = found else {
            return Ok(true);
        };
        let status = run.summary.status;
        if status.has_ended() {
            return Ok(true);
        }
        // A paused run lets the steps under way finish, and starts nothing.
        if status == RunStatus::Paused {
            return Ok(false);
        }
        if !self.enabled() {
            if work.tasks.is_empty() {
                self.paused(run_id, TURNED_OFF.to_owned(), true).await?;
            }
            return Ok(false);
        }
        let mut outputs: HashMap<String, Value> = checkpoints
            .into_iter()
            .map(|(step, checkpoint)| (step, checkpoint.output))
            .collect();
        let plan = match self.plan(&run) {
            Ok(plan) => plan.unfolded(&mut outputs),
            Err(error) => {
                let detail = match error {
                    EngineError::NotRegistered { .. } => format!(
                        "{error} Update tern to a version that has it to go on, or cancel the run."
                    ),
                    _ => format!("{error} Cancel the run, and start a new one."),
                };
                self.paused(run_id, detail, true).await?;
                return Ok(false);
            }
        };
        let looked = Looked {
            run,
            plan,
            outputs,
            steps,
            assigned,
        };
        match looked.plan.next(&looked.outputs) {
            Next::End(end) => {
                self.end(&looked.run, end, &looked.outputs).await?;
                Ok(true)
            }
            Next::Steps(ready) => {
                for step in ready {
                    let under_way = work.steps.values().any(|doing| doing.step.id == step.id);
                    if under_way {
                        continue;
                    }
                    if !self.take_up(&looked, step, work).await? {
                        break;
                    }
                }
                Ok(false)
            }
        }
    }

    /// Goes on with a step the run has come to and that is not under way: asks its question, has it
    /// wait, asks how an attempt the server lost sight of ended, or starts its next attempt. `false`
    /// when the run paused instead.
    async fn take_up(
        self: &Arc<Self>,
        looked: &Looked,
        step: &PlanStep,
        work: &mut Work,
    ) -> Result<bool, StoreError> {
        let Looked {
            run, plan, outputs, ..
        } = looked;
        let run_id = &run.summary.id;
        let input = match inputs(step, &run.input, outputs) {
            Ok(input) => input,
            Err(why) => {
                let detail = format!(
                    "Step {} cannot start, because {why}. This is a problem in tern: cancel the \
                     run, and report the problem.",
                    step.id
                );
                self.paused(run_id, detail, true).await?;
                return Ok(false);
            }
        };
        if let Some(ask) = &step.ask {
            return self.ask(looked, step, ask).await;
        }
        if step.kind == StepKind::Wait {
            return self.wait(run_id, step, &input).await;
        }
        let record = looked.steps.iter().find(|record| record.name == step.id);
        let confirm = self.autonomy().confirm_publishing;
        if let Some(question) = autonomy::lapsed(step, &input, record, confirm) {
            let (id, question, name) = (run_id.clone(), question.to_owned(), step.id.clone());
            let reopened = self
                .store
                .blocking(move |store| store.question_reopened(&id, &question, &name));
            let reopened = reopened.await?;
            self.drive(run_id.clone());
            return Ok(reopened);
        }
        let doing = Doing {
            step: step.clone(),
            pools: pools::of(
                step,
                &run.summary.workflow,
                plan.agent_limit,
                self.agent_limit(),
            ),
            agent: Planned::of(plan, step, &run.input, outputs),
            call: StepCall {
                run_id: run_id.clone(),
                step: step.id.clone(),
                kind: step.kind,
                operation: step.operation.clone(),
                attempt: record.map_or(0, |record| record.attempts),
                input,
                worktree: step.worktree.clone(),
                thread: record.and_then(|record| record.thread.clone()),
                left: None,
            },
        };
        // An attempt that was running when the server stopped: a retryable step runs again, and
        // any other is asked about first.
        let running = record.is_some_and(|record| record.status == StepStatus::Running);
        self.begin(doing, running && !step.retryable, work).await
    }

    /// Starts the step's next attempt, or asks about its `lost` one, once it has a place in each
    /// of its pools; until then it waits in line, and is taken up again when it is given one. The
    /// agent it works with is the one it has as it begins. `false` when the run was paused
    /// meanwhile.
    async fn begin(
        self: &Arc<Self>,
        mut doing: Doing,
        lost: bool,
        work: &mut Work,
    ) -> Result<bool, StoreError> {
        let (id, name) = (doing.call.run_id.clone(), doing.step.id.clone());
        let (kind, pools) = (doing.step.kind, doing.pools.clone());
        let Beginning {
            begun,
            given,
            agents,
        } = self
            .store
            .blocking(move |store| store.step_begun(&id, &name, kind, &pools, lost))
            .await?;
        self.go_on(given);
        if let Begun::Started(_) = begun {
            agents.apply(&mut doing.call, &doing.agent);
        }
        match begun {
            Begun::Paused => return Ok(false),
            Begun::Queued => {}
            Begun::Started(None) => {
                let recovery = self.executor.recover(doing.call.clone());
                work.start(doing, recovery);
            }
            Begun::Started(Some(attempt)) => {
                doing.call.attempt = attempt;
                let outcome = self.executor.execute(doing.call.clone());
                work.start(doing, async move { Recovery::Ended(outcome.await) });
            }
        }
        Ok(true)
    }

    /// Records how a step under way ended and gives its places to the next in line, or starts it
    /// when it turns out it never did.
    async fn ended(
        self: &Arc<Self>,
        work: &mut Work,
        ended: Result<(task::Id, Recovery), task::JoinError>,
    ) -> Result<(), StoreError> {
        let (id, recovery) = ended.unwrap_or_else(|error| {
            let reason = "tern had an internal error while it ran.".to_owned();
            (error.id(), Recovery::Ended(StepOutcome::Unknown(reason)))
        });
        let Some(doing) = work.steps.remove(&id) else {
            return Ok(());
        };
        match recovery {
            Recovery::NotStarted => self.begin(doing, false, work).await.map(drop),
            Recovery::Ended(outcome) => {
                let StepCall {
                    run_id, attempt, ..
                } = &doing.call;
                let PlanStep { id, retryable, .. } = &doing.step;
                self.record(run_id, id, *retryable, *attempt, outcome)
                    .await?;
                self.hand_out(Vec::new()).await;
                Ok(())
            }
        }
    }

    /// Opens the ask step's question, unless it is open already; its answer drives the run again.
    /// One about a pull request that the user's settings confirm is answered instead, the first
    /// time the run comes to it. `false` when the run paused instead.
    async fn ask(
        self: &Arc<Self>,
        looked: &Looked,
        step: &PlanStep,
        ask: &Ask,
    ) -> Result<bool, StoreError> {
        let run_id = &looked.run.summary.id;
        let agents = Agents {
            plan: &looked.plan,
            input: &looked.run.input,
            outputs: &looked.outputs,
            assigned: &looked.assigned,
        };
        let request = match questions::request(ask, agents, &looked.steps) {
            Ok(request) => request,
            Err(why) => {
                let detail = format!(
                    "Step {} cannot ask its question, because {why}. This is a problem in tern: \
                     cancel the run, and report the problem.",
                    step.id
                );
                self.paused(run_id, detail, true).await?;
                return Ok(false);
            }
        };
        let (id, name) = (run_id.clone(), step.id.clone());
        let first = !looked.steps.iter().any(|record| record.name == step.id);
        let confirm = self.autonomy().confirm_publishing;
        let answer = autonomy::answer(&looked.plan, step, &request, confirm);
        if let Some((answer, approved)) = answer.filter(|_| first)
            // A person is told what is wrong with it when they answer.
            && self.executor.unchanged(id.clone(), approved).await.is_ok()
        {
            let answered = self
                .store
                .blocking(move |store| store.question_settled(&id, &name, answer));
            let answered = answered.await?;
            if answered {
                tracing::info!(
                    run = run_id,
                    step = step.id,
                    ?confirm,
                    "a pull request goes out without a person, as the user's settings let it"
                );
                self.drive(run_id.clone());
            }
            return Ok(answered);
        }
        self.store
            .blocking(move |store| store.question_asked(&id, &name, &request))
            .await
    }

    /// Records how the step's attempt ended, pausing the run when it did not complete. A
    /// `retryable` one is tried again by itself.
    pub(super) async fn record(
        &self,
        run_id: &str,
        step: &str,
        retryable: bool,
        attempt: u32,
        outcome: StepOutcome,
    ) -> Result<(), StoreError> {
        let (id, name) = (run_id.to_owned(), step.to_owned());
        self.store
            .blocking(move |store| match outcome {
                StepOutcome::Done { output, said } => {
                    store.step_completed(&id, &name, attempt, &output, said.as_deref())
                }
                StepOutcome::Failed(reason) => {
                    store.step_failed(&id, &name, attempt, &reason)?;
                    let pauses = store.run(&id)?.map_or(0, |run| {
                        usize::try_from(run.summary.pauses).unwrap_or(usize::MAX)
                    });
                    // tern's app words these again in the user's language
                    // (`tern_scheduled::workflows::names`), as it does those above.
                    let (detail, held) = match RESUME_AFTER.get(pauses) {
                        Some(rest) if retryable => (
                            format!(
                                "Step {name} failed: {reason} tern tries it again in {} minutes.",
                                rest.as_secs() / 60
                            ),
                            false,
                        ),
                        _ if retryable => (
                            format!(
                                "Step {name} failed {} times in a row: {reason} Resume the run \
                                 to try it again, or cancel it.",
                                pauses + 1
                            ),
                            true,
                        ),
                        _ => (
                            format!(
                                "Step {name} failed: {reason} Resume the run to try it again, \
                                 or cancel it."
                            ),
                            true,
                        ),
                    };
                    store.run_paused(&id, &detail, held).map(drop)
                }
                StepOutcome::Unknown(reason) => {
                    store.step_interrupted(&id, &name, attempt, &reason)?;
                    let detail = format!(
                        "Step {name} was interrupted: {reason} Check what it did, then resume the \
                         run to run it again, or cancel it."
                    );
                    store.run_paused(&id, &detail, true).map(drop)
                }
            })
            .await
    }

    async fn end(
        self: &Arc<Self>,
        run: &Run,
        end: &End,
        outputs: &HashMap<String, Value>,
    ) -> Result<(), StoreError> {
        let result = match &end.result {
            None => Ok(Value::Null),
            Some(source) => source.resolve(&run.input, outputs),
        };
        let result = match result {
            Ok(result) => result,
            Err(why) => {
                let detail = format!(
                    "The run cannot end, because {why}. This is a problem in tern: cancel the \
                     run, and report the problem."
                );
                self.paused(&run.summary.id, detail, true).await?;
                return Ok(());
            }
        };
        let (id, outcome, detail) = (
            run.summary.id.clone(),
            end.ending.outcome(),
            end.detail.clone(),
        );
        let stopped = self
            .store
            .blocking(move |store| store.run_ended(&id, outcome, detail.as_deref(), &result))
            .await?;
        self.stop_all(stopped).await;
        Ok(())
    }

    /// What the executor sees of what a step waits for.
    pub(super) fn look_for(&self, watch: Watch) -> Boxed<Result<Seen, Unread>> {
        self.executor.look(watch)
    }

    /// Waits until no run is being driven.
    #[cfg(test)]
    async fn idle(&self) {
        loop {
            let settled = self.settled.notified();
            tokio::pin!(settled);
            settled.as_mut().enable();
            if self.lock_drives().is_empty() {
                return;
            }
            settled.await;
        }
    }
}

/// Reports what kept a run from going on for now.
pub(super) fn stuck(run_id: &str, error: &StoreError) {
    match error {
        // Cancelled, deleted or taken over meanwhile: there is nothing left to do here.
        StoreError::Ended { .. }
        | StoreError::NoRun(_)
        | StoreError::StaleAttempt { .. }
        | StoreError::StepCompleted { .. } => {}
        error => tracing::warn!(
            run = run_id,
            %error,
            "a workflow run could not go on; the next sweep tries again"
        ),
    }
}

/// The step's inputs, each checked against the type the plan declares.
fn inputs(
    step: &PlanStep,
    run_input: &Value,
    outputs: &HashMap<String, Value>,
) -> Result<Map<String, Value>, String> {
    step.inputs
        .iter()
        .map(|input| {
            let value = input
                .from
                .resolve(run_input, outputs)
                .map_err(|why| format!("its input {} is missing: {why}", input.name))?;
            if !input.kind.admits(&value) {
                return Err(format!(
                    "its input {} should be {} but is {}",
                    input.name,
                    input.kind.as_str(),
                    kind_of(&value)
                ));
            }
            Ok((input.name.clone(), value))
        })
        .collect()
}

#[cfg(test)]
#[path = "engine_tests.rs"]
mod tests;
