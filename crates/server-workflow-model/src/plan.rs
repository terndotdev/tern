//! A workflow's execution plan: the whole graph of a run, known before it starts.
//!
//! One of tern's templates builds a plan from a run's inputs, and the same template version builds
//! the same plan again when the run is resumed, so a plan is never stored. A plan names its steps
//! by ids that stay the same across a restart, since each step's record is kept under its id.
//!
//! A run starts at the plan's start. When a step completes, its transition picks the next step or
//! how the run ends, by the step's own output where it branches. A step reads the run's inputs and
//! the outputs of the steps it depends on, each checked against the type it declares before the
//! step starts. Where several paths meet, a step can also read what a step on only some of them
//! produced ([`Source::Maybe`]), and gets nothing when the run came another way.
//!
//! A [`Fork`] starts several branches at the same time, and names the step that joins them. Every
//! path of a branch leads to the join, which starts once each branch has got there, so whatever it
//! reads from any of them is there, by the name it declares and never by which finished first. The
//! branches are independent: none has a step of another, reads one, or ends the run by itself.
//!
//! A step can take a place in named [`Pool`]s while it works, and a plan can limit how many agent
//! steps of its template work at once; its engine says who goes first.
//!
//! An agent step can work in a worktree the run owns instead of the project's own folder. The plan
//! only names it, and steps that name the same one share it, one after the other.
//!
//! An agent step can work through a list that an earlier step produces ([`Each`]). It becomes one
//! step for each item once the list is there.
//!
//! An ask step puts a question to a person and goes on by the choice they make. Its transition
//! names a step or an end for every choice, and one more for a question that ends unanswered,
//! withdrawn or expired, so not answering never takes a path a choice takes. A choice can say what
//! picking it approves ([`Choice::approves`]), and is refused once that is no longer as it was
//! when the question was asked.
//!
//! A step of the server's own that [publishes](PlanStep::publishes) something is only ever led to by
//! a choice that approves it, so no run of any plan does that without that choice having been made:
//! by a person, or by the user's settings when they say so.
//! A wait step waits for something outside the server, such as a pull request's checks, and lets go
//! of the run until then.
//!
//! [`Plan::validate`] refuses a plan before any run starts from it: an unsupported format,
//! duplicate ids, a reference to a step that does not exist, a cycle, a step no path reaches, a
//! step that reads a step that may not have run before it, branches that are not independent or do
//! not join, a step that would wait for a pool it already holds, branches that would work in one
//! worktree at the same time, a list that could be worked through in no way or by steps whose names
//! others have, a question whose choices its transition does not each lead from, or a step that
//! would publish something no one confirmed.

mod fan_out;

use std::collections::{HashMap, HashSet};
use std::fmt;

use serde_json::Value;

pub use self::fan_out::{Each, WORKERS, WORKERS_MAX, WORKTREES, Worker};
use crate::{Outcome, RunStatus, StepKind};

/// The plan format this version of tern carries out.
pub const PLAN_FORMAT: u32 = 1;

/// Stands in a choice's description for the model of the step the choice goes [by](Choice::by).
pub const MODEL: &str = "{model}";

/// How long a worktree's name can be, which leaves room for the rest of its branch's.
const WORKTREE_NAME_MAX: usize = 40;

#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    /// [`PLAN_FORMAT`] for a plan this version of tern builds.
    pub format: u32,
    /// What a run starts with: a step, or branches.
    pub start: Target,
    pub steps: Vec<PlanStep>,
    /// How many agent steps of the template's runs work at once, whatever its version; the
    /// server's own limit applies beside it. `None` for that limit alone.
    pub agent_limit: Option<u32>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PlanStep {
    /// Stable across versions of tern that build the same template version: the step's records
    /// are kept under it.
    pub id: String,
    pub kind: StepKind,
    /// Which of tern's built-in operations the step performs. Never a command or a script.
    pub operation: String,
    pub inputs: Vec<Input>,
    /// The steps that must have completed before this one starts, whose outputs it may read.
    pub after: Vec<String>,
    /// Whether the step may run again after a failure without a person deciding: only an internal
    /// step that does the same thing however many times it runs, or a wait.
    pub retryable: bool,
    /// The pools the step holds a place in while it works.
    pub pools: Vec<Pool>,
    /// The run's worktree an agent step works in, by the plan's own name for it: lowercase
    /// letters, digits and hyphens. `None` for the project's own folder.
    pub worktree: Option<String>,
    /// The question an ask step puts to a person; `None` for every other kind.
    pub ask: Option<Ask>,
    /// The list the step works through, one step for each item.
    pub each: Option<Each>,
    /// Set on one of the steps such a step became.
    pub worker: Option<Worker>,
    /// Whether the step sends something where others see it, such as a push, a pull request or a
    /// comment. A person confirms each start of a run that does, and what the server itself sends
    /// once more in the run, as it is then sent. The user's settings can let agents and schedules
    /// start one too, and confirm what is sent.
    pub publishes: bool,
    pub next: Transition,
}

impl PlanStep {
    /// A step that ends the run as completed, with nothing to read and no retries.
    pub fn new(id: &str, kind: StepKind, operation: &str) -> Self {
        Self {
            id: id.to_owned(),
            kind,
            operation: operation.to_owned(),
            inputs: Vec::new(),
            after: Vec::new(),
            retryable: false,
            pools: Vec::new(),
            worktree: None,
            ask: None,
            each: None,
            worker: None,
            publishes: false,
            next: Transition::To(Target::End(End::new(Ending::Completed))),
        }
    }

    /// A step that asks a person `ask`. Its transition goes on by their choice
    /// ([`Transition::choices`]).
    pub fn ask(id: &str, ask: Ask) -> Self {
        let mut step = Self::new(id, StepKind::Ask, "ask");
        step.ask = Some(ask);
        step
    }

    pub fn input(mut self, name: &str, kind: InputKind, from: Source) -> Self {
        self.inputs.push(Input {
            name: name.to_owned(),
            kind,
            from,
        });
        self
    }

    pub fn after(mut self, step: &str) -> Self {
        self.after.push(step.to_owned());
        self
    }

    pub fn retryable(mut self) -> Self {
        self.retryable = true;
        self
    }

    /// Takes a place in the pool `name` while the step works, which at most `limit` steps do.
    pub fn pool(mut self, name: &str, limit: u32) -> Self {
        self.pools.push(Pool::new(name, limit));
        self
    }

    /// Works in the run's worktree `name`, made when the first step that names it starts.
    pub fn worktree(mut self, name: &str) -> Self {
        self.worktree = Some(name.to_owned());
        self
    }

    /// Sends something where others see it.
    pub fn publishes(mut self) -> Self {
        self.publishes = true;
        self
    }

    pub fn then(mut self, next: Transition) -> Self {
        self.next = next;
        self
    }

    /// The steps it reads without being sure they ran.
    fn maybe_after(&self) -> impl Iterator<Item = &str> {
        let ask = self.ask.iter().flat_map(|ask| {
            let approved = ask
                .choices
                .iter()
                .filter_map(|choice| choice.approves.as_ref());
            ask.text.iter().chain([&ask.title]).chain(approved)
        });
        let read = self.inputs.iter().map(|input| &input.from).chain(ask);
        read.filter_map(|source| match source {
            Source::Maybe { step, .. } => Some(step.as_str()),
            _ => None,
        })
    }
}

/// Places that steps of every run on the server share by the pool's name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pool {
    pub name: String,
    /// How many steps hold a place at once. With 1, the pool is a lock.
    pub limit: u32,
}

impl Pool {
    pub fn new(name: &str, limit: u32) -> Self {
        Self {
            name: name.to_owned(),
            limit,
        }
    }
}

/// A question a person answers before the run goes on.
#[derive(Debug, Clone, PartialEq)]
pub struct Ask {
    /// What the person decides, in a line. Read when the question is asked, so it can name what
    /// the steps before it found; it must be text.
    pub title: Source,
    /// What the person should know before deciding, when the title does not say it all.
    pub text: Option<Source>,
    pub choices: Vec<Choice>,
    /// The steps whose threads and results bear on the decision, for the person to read before
    /// answering. The question runs after each of them.
    pub references: Vec<String>,
}

impl Ask {
    pub fn new(title: Source, choices: Vec<Choice>) -> Self {
        Self {
            title,
            text: None,
            choices,
            references: Vec::new(),
        }
    }

    pub fn text(mut self, text: Source) -> Self {
        self.text = Some(text);
        self
    }

    pub fn reference(mut self, step: &str) -> Self {
        self.references.push(step.to_owned());
        self
    }

    pub fn choice(&self, value: &str) -> Option<&Choice> {
        self.choices.iter().find(|choice| choice.value == value)
    }
}

/// One of the answers a person can give, by name.
#[derive(Debug, Clone, PartialEq)]
pub struct Choice {
    /// What the person picks, and what the ask step's output holds at `/choice`.
    pub value: String,
    /// [`MODEL`] in it is the model of the agent step `by`, which a person can change after the
    /// run started.
    pub description: Option<String>,
    pub by: Option<String>,
    /// Picking it needs a reason, which the answer must give.
    pub require_reason: bool,
    /// What picking it approves, such as the contents of a worktree: read when the question is
    /// asked, when it becomes a [value](Source::Value) of the question, and checked by the
    /// executor before an answer counts.
    pub approves: Option<Source>,
}

impl Choice {
    pub fn new(value: &str) -> Self {
        Self {
            value: value.to_owned(),
            description: None,
            by: None,
            require_reason: false,
            approves: None,
        }
    }

    pub fn description(mut self, description: &str) -> Self {
        self.description = Some(description.to_owned());
        self
    }

    /// Names the model of the agent step `step` where its description says [`MODEL`].
    pub fn by(mut self, step: &str) -> Self {
        self.by = Some(step.to_owned());
        self
    }

    /// The description with the model `named` gives for a step.
    pub fn described(&self, named: impl FnOnce(&str) -> Option<String>) -> Option<String> {
        let description = self.description.as_deref()?;
        let Some(by) = &self.by else {
            return Some(description.to_owned());
        };
        let model = named(by).unwrap_or_else(|| "an unknown model".to_owned());
        Some(description.replace(MODEL, &model))
    }

    pub fn require_reason(mut self) -> Self {
        self.require_reason = true;
        self
    }

    pub fn approves(mut self, what: Source) -> Self {
        self.approves = Some(what);
        self
    }
}

/// A value a step reads, and the type it must have.
#[derive(Debug, Clone, PartialEq)]
pub struct Input {
    pub name: String,
    pub kind: InputKind,
    pub from: Source,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputKind {
    Text,
    Number,
    Boolean,
    List,
    Object,
    /// Any JSON value, `null` included.
    Any,
}

impl InputKind {
    pub fn admits(self, value: &Value) -> bool {
        match self {
            Self::Text => value.is_string(),
            Self::Number => value.is_number(),
            Self::Boolean => value.is_boolean(),
            Self::List => value.is_array(),
            Self::Object => value.is_object(),
            Self::Any => true,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Number => "a number",
            Self::Boolean => "true or false",
            Self::List => "a list",
            Self::Object => "an object",
            Self::Any => "any value",
        }
    }
}

/// What `value` is, in the words [`InputKind::as_str`] has for what it should be.
pub fn kind_of(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "true or false",
        Value::Number(_) => "a number",
        Value::String(_) => "text",
        Value::Array(_) => "a list",
        Value::Object(_) => "an object",
    }
}

/// Where a value comes from. A pointer is a JSON pointer: empty for the whole value.
#[derive(Debug, Clone, PartialEq)]
pub enum Source {
    Value(Value),
    /// Part of what the run was started with.
    Input(String),
    /// Part of what a completed step produced.
    Output {
        step: String,
        pointer: String,
    },
    /// The same of a step that only some of the paths here lead by: `null` on the others.
    Maybe {
        step: String,
        pointer: String,
    },
    /// Part of the item a step works on, of the list it works through ([`PlanStep::each`]).
    Item(String),
}

impl Source {
    pub fn input(pointer: &str) -> Self {
        Self::Input(pointer.to_owned())
    }

    pub fn output(step: &str, pointer: &str) -> Self {
        Self::Output {
            step: step.to_owned(),
            pointer: pointer.to_owned(),
        }
    }

    pub fn maybe(step: &str, pointer: &str) -> Self {
        Self::Maybe {
            step: step.to_owned(),
            pointer: pointer.to_owned(),
        }
    }

    fn pointer(&self) -> Option<&str> {
        match self {
            Self::Value(_) => None,
            Self::Input(pointer)
            | Self::Output { pointer, .. }
            | Self::Maybe { pointer, .. }
            | Self::Item(pointer) => Some(pointer),
        }
    }

    /// The value, read from the run's input and its completed steps' outputs; `Err` says what is
    /// missing.
    pub fn resolve(
        &self,
        input: &Value,
        outputs: &HashMap<String, Value>,
    ) -> Result<Value, String> {
        match self {
            Self::Value(value) => Ok(value.clone()),
            Self::Input(pointer) => input
                .pointer(pointer)
                .cloned()
                .ok_or_else(|| format!("the run's input has nothing at {pointer:?}")),
            Self::Item(_) => Err("the list the step works through is not there".to_owned()),
            Self::Maybe { step, .. } if !outputs.contains_key(step) => Ok(Value::Null),
            Self::Output { step, pointer } | Self::Maybe { step, pointer } => outputs
                .get(step)
                .ok_or_else(|| format!("step {step} has not completed"))?
                .pointer(pointer)
                .cloned()
                .ok_or_else(|| format!("the output of step {step} has nothing at {pointer:?}")),
        }
    }
}

/// What follows a completed step.
#[derive(Debug, Clone, PartialEq)]
pub enum Transition {
    To(Target),
    /// The first case whose value equals the step's output at `on`, else `otherwise`.
    Branch {
        on: String,
        cases: Vec<(Value, Target)>,
        otherwise: Target,
    },
}

impl Transition {
    /// Where an ask step goes for each choice, and where it goes when its question ends
    /// unanswered, because it was withdrawn or expired.
    pub fn choices(cases: Vec<(&str, Target)>, unanswered: Target) -> Self {
        Self::Branch {
            on: "/choice".to_owned(),
            cases: cases
                .into_iter()
                .map(|(choice, target)| (Value::String(choice.to_owned()), target))
                .collect(),
            otherwise: unanswered,
        }
    }

    /// The next step after this one, given the step's output.
    pub fn target(&self, output: &Value) -> &Target {
        match self {
            Self::To(target) => target,
            Self::Branch {
                on,
                cases,
                otherwise,
            } => {
                let found = output.pointer(on);
                cases
                    .iter()
                    .find(|(value, _)| Some(value) == found)
                    .map_or(otherwise, |(_, target)| target)
            }
        }
    }

    fn targets(&self) -> Vec<&Target> {
        match self {
            Self::To(target) => vec![target],
            Self::Branch {
                cases, otherwise, ..
            } => cases
                .iter()
                .map(|(_, target)| target)
                .chain([otherwise])
                .collect(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Target {
    Step(String),
    Fork(Fork),
    End(End),
}

impl Target {
    pub fn step(id: &str) -> Self {
        Self::Step(id.to_owned())
    }

    pub fn fork(branches: &[&str], join: &str) -> Self {
        Self::Fork(Fork {
            branches: branches.iter().map(|&step| step.to_owned()).collect(),
            join: join.to_owned(),
        })
    }

    /// The steps it leads to at once.
    pub fn steps(&self) -> &[String] {
        match self {
            Self::Step(step) => std::slice::from_ref(step),
            Self::Fork(fork) => &fork.branches,
            Self::End(_) => &[],
        }
    }
}

/// Branches that run at the same time, until each has led to the step that joins them.
#[derive(Debug, Clone, PartialEq)]
pub struct Fork {
    /// The first step of each branch.
    pub branches: Vec<String>,
    /// The step that starts once every branch has led to it.
    pub join: String,
}

/// What a run does next.
#[derive(Debug, Clone, PartialEq)]
pub enum Next<'a> {
    /// The steps under way or to start, one for each branch that still has some, in the order the
    /// plan names the branches, or as many as work through a list at once. A branch waiting at its
    /// join has none.
    Steps(Vec<&'a PlanStep>),
    End(&'a End),
}

/// Where following a plan through its completed steps leads.
enum Reached<'a> {
    /// A step that has not completed.
    Step,
    /// The step that joins the branch followed.
    Join,
    End(&'a End),
}

/// How a run ends, and what it produces.
#[derive(Debug, Clone, PartialEq)]
pub struct End {
    pub ending: Ending,
    /// Why, for a person reading the run.
    pub detail: Option<String>,
    /// `None` for `null`.
    pub result: Option<Source>,
}

impl End {
    pub fn new(ending: Ending) -> Self {
        Self {
            ending,
            detail: None,
            result: None,
        }
    }

    pub fn result(mut self, result: Source) -> Self {
        self.result = Some(result);
        self
    }

    pub fn detail(mut self, detail: &str) -> Self {
        self.detail = Some(detail.to_owned());
        self
    }
}

/// The ways a plan ends a run by itself. Only a person cancels a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ending {
    Completed,
    Stopped,
    Skipped,
}

impl Ending {
    pub fn outcome(self) -> Outcome {
        match self {
            Self::Completed => Outcome::Completed,
            Self::Stopped => Outcome::Stopped,
            Self::Skipped => Outcome::Skipped,
        }
    }

    /// The status of a run that ended so.
    pub fn status(self) -> RunStatus {
        match self {
            Self::Completed => RunStatus::Completed,
            Self::Stopped => RunStatus::Stopped,
            Self::Skipped => RunStatus::Skipped,
        }
    }
}

/// Why a plan cannot run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlanError {
    UnsupportedFormat(u32),
    NoSteps,
    BadId(String),
    DuplicateStep(String),
    DuplicateInput {
        step: String,
        input: String,
    },
    UnsupportedKind {
        step: String,
        kind: StepKind,
    },
    /// Only an internal step or a wait runs again by itself.
    RetriedOutsideServer(String),
    /// `what` names a step that does not exist.
    UnknownStep {
        what: String,
        step: String,
    },
    BadPointer {
        what: String,
        pointer: String,
    },
    /// `path` goes back to its own start.
    Cycle(Vec<String>),
    Unreachable(String),
    /// `what` forks into no branches.
    NoBranches(String),
    /// Two branches lead to the step, or a branch does and so does a path outside it, so it could
    /// run twice.
    SharedStep(String),
    /// The branch starting with `branch` has a path that does not lead to `join`.
    Unjoined {
        branch: String,
        join: String,
    },
    /// The step ends the run while the branches beside it still run.
    EndsInBranch(String),
    /// A pool with no name or places, or a name tern keeps for itself.
    BadPool {
        step: String,
        pool: String,
    },
    /// The step takes the pool twice, so it would wait for itself.
    PoolHeld {
        step: String,
        pool: String,
    },
    /// An ask or a wait step takes a pool, and would hold a place while it waits.
    PoolWhileWaiting(String),
    /// The plan lets none of its agent steps work.
    NoAgents,
    /// The step names a worktree by something else than its plain name.
    BadWorktree {
        step: String,
        worktree: String,
    },
    /// Only an agent works in a worktree.
    WorktreeWithoutAgent(String),
    /// Branches that run at the same time would work in one worktree, and each other's changes.
    WorktreeShared {
        worktree: String,
        steps: [String; 2],
    },
    /// An ask step without its question, or a question on a step of another kind.
    QuestionKind(String),
    NoChoices(String),
    /// A choice with no name, or with the name of another choice.
    BadChoice {
        step: String,
        choice: String,
    },
    /// The ask step's transition does not branch on `/choice` with exactly one case for each of
    /// its choices.
    ChoicesUnmapped(String),
    /// `step` reads `read`, which it does not list among the steps it runs after.
    Undeclared {
        step: String,
        read: String,
    },
    /// Some path reaches `step` without running `after` first.
    MayNotHaveRun {
        step: String,
        after: String,
    },
    /// The step cannot work through a list, and why.
    BadList {
        step: String,
        why: &'static str,
    },
    /// A step or a worktree has the `name` that one of the workers of `step` can get.
    WorkerName {
        name: String,
        step: String,
    },
    /// `what` reads an item, but works through no list.
    NoItem(String),
    /// The server would publish something by itself, without a choice that approves it right before.
    Unconfirmed(String),
}

impl fmt::Display for PlanError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedFormat(format) => write!(
                f,
                "the plan is in format {format}, and this version of tern carries out format \
                 {PLAN_FORMAT}"
            ),
            Self::NoSteps => f.write_str("the plan has no steps"),
            Self::BadId(id) => write!(f, "{id:?} is not a step id: an id needs a visible name"),
            Self::DuplicateStep(id) => write!(f, "two steps have the id {id}"),
            Self::DuplicateInput { step, input } => {
                write!(f, "step {step} has two inputs named {input}")
            }
            Self::UnsupportedKind { step, kind } => write!(
                f,
                "step {step} is of kind {}, which this version of tern cannot run yet",
                kind.as_str()
            ),
            Self::RetriedOutsideServer(step) => write!(
                f,
                "step {step} is retried by itself, but only an internal step may be: whatever acts \
                 outside the server waits for a person after a failure"
            ),
            Self::UnknownStep { what, step } => {
                write!(f, "{what} names step {step}, which the plan lacks")
            }
            Self::BadPointer { what, pointer } => {
                write!(f, "{what} reads {pointer:?}, which is not a JSON pointer")
            }
            Self::Cycle(path) => write!(f, "the steps {} go round in a cycle", path.join(" → ")),
            Self::Unreachable(step) => write!(f, "no path from the start reaches step {step}"),
            Self::NoBranches(what) => write!(f, "{what} starts no branches"),
            Self::SharedStep(step) => write!(
                f,
                "step {step} belongs to more than one of the branches that run at the same time"
            ),
            Self::Unjoined { branch, join } => write!(
                f,
                "the branch starting with step {branch} does not always lead to step {join}, which \
                 joins it"
            ),
            Self::EndsInBranch(step) => write!(
                f,
                "step {step} ends the run while other branches may still run; lead to the join \
                 and end the run after it"
            ),
            Self::BadPool { step, pool } => write!(
                f,
                "step {step} takes the pool {pool:?}, but a pool needs at least one place and a \
                 name without \"/\" that does not start with \"@\""
            ),
            Self::PoolHeld { step, pool } => write!(
                f,
                "step {step} takes the pool {pool} while it holds a place in it already, so it \
                 could wait for itself"
            ),
            Self::PoolWhileWaiting(step) => write!(
                f,
                "step {step} takes a pool, but would hold its place for as long as it waits for an \
                 answer or a signal"
            ),
            Self::NoAgents => {
                f.write_str("its limit of agent steps is 0, so none of them would ever start")
            }
            Self::BadWorktree { step, worktree } => write!(
                f,
                "step {step} names its worktree {worktree:?}, but a name is at most \
                 {WORKTREE_NAME_MAX} lowercase letters, digits and hyphens"
            ),
            Self::WorktreeWithoutAgent(step) => {
                write!(
                    f,
                    "step {step} names a worktree, but only an agent step works in one"
                )
            }
            Self::WorktreeShared {
                worktree,
                steps: [one, other],
            } => write!(
                f,
                "steps {one} and {other} may run at the same time, so they cannot both work in the \
                 worktree {worktree}"
            ),
            Self::QuestionKind(step) => write!(
                f,
                "step {step} must be an ask step to carry a question, and an ask step needs one"
            ),
            Self::NoChoices(step) => write!(f, "the question of step {step} offers no choices"),
            Self::BadChoice { step, choice } => write!(
                f,
                "the question of step {step} has the choice {choice:?} without a name of its own"
            ),
            Self::ChoicesUnmapped(step) => write!(
                f,
                "step {step} must go on by its question's choice, with one case for each choice \
                 and another for a question left unanswered"
            ),
            Self::Undeclared { step, read } => {
                write!(f, "step {step} reads step {read} without running after it")
            }
            Self::MayNotHaveRun { step, after } => write!(
                f,
                "step {step} runs after step {after}, but a path reaches it without step {after}"
            ),
            Self::BadList { step, why } => {
                write!(f, "step {step} cannot work through a list, because {why}")
            }
            Self::WorkerName { name, step } => write!(
                f,
                "a step or a worktree is named {name}, as one of the steps that work through the \
                 list of step {step} can be; give it another name"
            ),
            Self::NoItem(what) => write!(
                f,
                "{what} reads an item of a list, but the step works through none"
            ),
            Self::Unconfirmed(step) => write!(
                f,
                "step {step} publishes something, but not only a choice that approves it leads there"
            ),
        }
    }
}

impl std::error::Error for PlanError {}

impl Plan {
    pub fn new(start: Target, steps: Vec<PlanStep>) -> Self {
        Self {
            format: PLAN_FORMAT,
            start,
            steps,
            agent_limit: None,
        }
    }

    pub fn agent_limit(mut self, limit: u32) -> Self {
        self.agent_limit = Some(limit);
        self
    }

    pub fn step(&self, id: &str) -> Option<&PlanStep> {
        self.steps.iter().find(|step| step.id == id)
    }

    /// Whether any path of the plan sends something where others see it.
    pub fn publishes(&self) -> bool {
        self.steps.iter().any(|step| step.publishes)
    }

    /// What a run does next, past the steps that have completed with `outputs`. The plan has been
    /// [checked](Self::validate).
    pub fn next(&self, outputs: &HashMap<String, Value>) -> Next<'_> {
        let mut steps = Vec::new();
        let reached = match self.lead(&self.start, outputs, &mut steps) {
            Ok(step) => self.follow(step, None, outputs, &mut steps),
            Err(reached) => reached,
        };
        match reached {
            Reached::End(end) => Next::End(end),
            Reached::Step | Reached::Join => Next::Steps(steps),
        }
    }

    /// Follows the completed steps from `step` on, up to `join` in a branch, adding the first step
    /// of each path that has not completed to `steps`.
    fn follow<'a>(
        &'a self,
        mut step: &'a str,
        join: Option<&str>,
        outputs: &HashMap<String, Value>,
        steps: &mut Vec<&'a PlanStep>,
    ) -> Reached<'a> {
        loop {
            if join == Some(step) {
                return Reached::Join;
            }
            // A checked plan names only its own steps.
            let Some(at) = self.step(step) else {
                return Reached::Step;
            };
            let Some(output) = outputs.get(step) else {
                match at.each.as_ref().and_then(|each| each.open(outputs)) {
                    Some(open) => steps.extend(open.iter().filter_map(|worker| self.step(worker))),
                    None => steps.push(at),
                }
                return Reached::Step;
            };
            step = match self.lead(at.next.target(output), outputs, steps) {
                Ok(next) => next,
                Err(reached) => return reached,
            };
        }
    }

    /// The step `target` leads to: the join of a fork once each of its branches has got there.
    fn lead<'a>(
        &'a self,
        target: &'a Target,
        outputs: &HashMap<String, Value>,
        steps: &mut Vec<&'a PlanStep>,
    ) -> Result<&'a str, Reached<'a>> {
        match target {
            Target::Step(step) => Ok(step),
            Target::End(end) => Err(Reached::End(end)),
            Target::Fork(fork) => {
                let mut joined = true;
                for branch in &fork.branches {
                    let reached = self.follow(branch, Some(&fork.join), outputs, steps);
                    joined &= matches!(reached, Reached::Join);
                }
                if joined {
                    Ok(&fork.join)
                } else {
                    Err(Reached::Step)
                }
            }
        }
    }

    /// Checks everything a run of the plan relies on, before one starts.
    pub fn validate(&self) -> Result<(), PlanError> {
        if self.format != PLAN_FORMAT {
            return Err(PlanError::UnsupportedFormat(self.format));
        }
        if self.steps.is_empty() {
            return Err(PlanError::NoSteps);
        }
        if self.agent_limit == Some(0) {
            return Err(PlanError::NoAgents);
        }
        let mut ids = HashSet::new();
        for step in &self.steps {
            if step.id.trim().is_empty() {
                return Err(PlanError::BadId(step.id.clone()));
            }
            if !ids.insert(step.id.as_str()) {
                return Err(PlanError::DuplicateStep(step.id.clone()));
            }
        }
        let known = |what: String, step: &str| {
            if ids.contains(step) {
                Ok(())
            } else {
                Err(PlanError::UnknownStep {
                    what,
                    step: step.to_owned(),
                })
            }
        };
        check_target("the start", &self.start, &known)?;
        for step in &self.steps {
            self.check_step(step, &known)?;
        }
        self.check_lists()?;
        self.check_confirmed()?;
        self.check_order()
    }

    /// Checks that nothing but a choice that approves something leads to a step with which the
    /// server itself publishes. An agent's step is not one: its access says what it may do.
    fn check_confirmed(&self) -> Result<(), PlanError> {
        let unconfirmed = |steps: &[String]| {
            let mut steps = steps.iter().filter_map(|id| self.step(id));
            match steps.find(|step| step.publishes && step.kind == StepKind::Step) {
                Some(step) => Err(PlanError::Unconfirmed(step.id.clone())),
                None => Ok(()),
            }
        };
        let joined = |target: &Target| match target {
            Target::Fork(fork) => unconfirmed(std::slice::from_ref(&fork.join)),
            _ => Ok(()),
        };
        unconfirmed(self.start.steps())?;
        joined(&self.start)?;
        for step in &self.steps {
            let choices = step.ask.iter().flat_map(|ask| &ask.choices);
            let approving: Vec<&str> = choices
                .filter(|choice| choice.approves.is_some())
                .map(|choice| choice.value.as_str())
                .collect();
            let (cases, otherwise): (&[_], _) = match &step.next {
                Transition::To(target) => (&[], target),
                Transition::Branch {
                    cases, otherwise, ..
                } => (cases, otherwise),
            };
            unconfirmed(otherwise.steps())?;
            joined(otherwise)?;
            for (value, target) in cases {
                if !value
                    .as_str()
                    .is_some_and(|value| approving.contains(&value))
                {
                    unconfirmed(target.steps())?;
                }
                joined(target)?;
            }
        }
        Ok(())
    }

    fn check_step(
        &self,
        step: &PlanStep,
        known: &impl Fn(String, &str) -> Result<(), PlanError>,
    ) -> Result<(), PlanError> {
        let id = &step.id;
        // What the step reads is checked, and was produced by a step it runs after.
        let reads = |what: &str, source: &Source| {
            if let (Source::Item(pointer), Some(_)) = (source, &step.each) {
                return check_pointer(what, pointer);
            }
            check_source(what, source, known)?;
            match source {
                Source::Output { step: read, .. } if !step.after.contains(read) => {
                    Err(PlanError::Undeclared {
                        step: id.clone(),
                        read: read.clone(),
                    })
                }
                _ => Ok(()),
            }
        };
        if matches!(step.kind, StepKind::Sleep | StepKind::Queue) {
            return Err(PlanError::UnsupportedKind {
                step: id.clone(),
                kind: step.kind,
            });
        }
        if step.retryable && !matches!(step.kind, StepKind::Step | StepKind::Wait) {
            return Err(PlanError::RetriedOutsideServer(id.clone()));
        }
        for after in &step.after {
            known(format!("step {id}'s dependency"), after)?;
        }
        let mut names = HashSet::new();
        for input in &step.inputs {
            if !names.insert(input.name.as_str()) {
                return Err(PlanError::DuplicateInput {
                    step: id.clone(),
                    input: input.name.clone(),
                });
            }
            reads(&format!("step {id}'s input {}", input.name), &input.from)?;
        }
        if let Some(Each { step, pointer, .. }) = &step.each {
            reads(&format!("step {id}'s list"), &Source::output(step, pointer))?;
        }
        check_pools(step)?;
        check_worktree(step)?;
        if (step.kind == StepKind::Ask) != step.ask.is_some() {
            return Err(PlanError::QuestionKind(id.clone()));
        }
        if let Some(ask) = &step.ask {
            check_ask(step, ask, &reads, known)?;
        }
        if let Transition::Branch { on, .. } = &step.next {
            check_pointer(&format!("step {id}'s branch"), on)?;
        }
        for target in step.next.targets() {
            check_target(&format!("step {id}'s transition"), target, known)?;
        }
        Ok(())
    }

    /// Cycles, reachability, that branches are independent and join, and that what each step reads
    /// has run on every path to it.
    fn check_order(&self) -> Result<(), PlanError> {
        let index: HashMap<&str, usize> = self
            .steps
            .iter()
            .enumerate()
            .map(|(at, step)| (step.id.as_str(), at))
            .collect();
        let next: Vec<Vec<usize>> = self
            .steps
            .iter()
            .map(|step| {
                step.next
                    .targets()
                    .into_iter()
                    .flat_map(Target::steps)
                    .map(|id| index[id.as_str()])
                    .collect()
            })
            .collect();
        // A dependency comes before its step as surely as a transition does.
        let mut edges = next.clone();
        for (at, step) in self.steps.iter().enumerate() {
            for after in step
                .after
                .iter()
                .map(String::as_str)
                .chain(step.maybe_after())
            {
                edges[index[after]].push(at);
            }
        }
        if let Some(cycle) = find_cycle(&edges) {
            return Err(PlanError::Cycle(
                cycle
                    .into_iter()
                    .map(|at| self.steps[at].id.clone())
                    .collect(),
            ));
        }

        // Which steps have surely completed when each one starts, in an order where every step
        // comes after the steps that lead to it.
        let starts: Vec<usize> = self
            .start
            .steps()
            .iter()
            .map(|id| index[id.as_str()])
            .collect();
        let order = reachable_order(&starts, &next);
        if let Some(unreached) = (0..self.steps.len()).find(|at| !order.contains(at)) {
            return Err(PlanError::Unreachable(self.steps[unreached].id.clone()));
        }
        let mut paths = Paths {
            steps: &self.steps,
            index: &index,
            forks: Vec::new(),
            branch: vec![None; self.steps.len()],
            done: vec![None; self.steps.len()],
        };
        paths.lead("", &self.start, None, &HashSet::new())?;
        for &at in &order {
            paths.join(at)?;
            let step = &self.steps[at];
            let mut done = paths.done[at].clone().unwrap_or_default();
            for after in &step.after {
                if !done.contains(&index[after.as_str()]) {
                    return Err(PlanError::MayNotHaveRun {
                        step: step.id.clone(),
                        after: after.clone(),
                    });
                }
            }
            done.insert(at);
            let branch = paths.branch[at].flatten();
            for target in step.next.targets() {
                paths.lead(&step.id, target, branch, &done)?;
            }
        }
        paths.check_worktrees()
    }
}

/// A branch of a fork, by their places in [`Paths::forks`] and [`Fork::branches`].
type Branch = (usize, usize);

/// The paths through a plan, followed from its start, each step after all that lead to it.
struct Paths<'a> {
    steps: &'a [PlanStep],
    index: &'a HashMap<&'a str, usize>,
    forks: Vec<Forked<'a>>,
    /// The innermost branch each step reached so far is in: `Some(None)` outside every fork.
    branch: Vec<Option<Option<Branch>>>,
    /// What has surely completed when each step starts.
    done: Vec<Option<HashSet<usize>>>,
}

struct Forked<'a> {
    fork: &'a Fork,
    /// The branch the fork itself is in.
    within: Option<Branch>,
    /// What has surely completed when each branch gets to the join.
    joined: Vec<Option<HashSet<usize>>>,
}

impl<'a> Paths<'a> {
    /// Goes on to `target` from `step`, in `branch`, once the steps in `done` have completed.
    fn lead(
        &mut self,
        step: &str,
        target: &'a Target,
        branch: Option<Branch>,
        done: &HashSet<usize>,
    ) -> Result<(), PlanError> {
        match target {
            Target::Step(next) => self.arrive(self.index[next.as_str()], branch, done),
            Target::Fork(fork) => {
                // Two paths that fork the same way lead to the same branches, not to them twice.
                let known = self
                    .forks
                    .iter()
                    .position(|known| known.fork == fork && known.within == branch);
                let at = known.unwrap_or(self.forks.len());
                if known.is_none() {
                    self.forks.push(Forked {
                        fork,
                        within: branch,
                        joined: vec![None; fork.branches.len()],
                    });
                }
                for (nth, first) in fork.branches.iter().enumerate() {
                    self.arrive(self.index[first.as_str()], Some((at, nth)), done)?;
                }
                Ok(())
            }
            Target::End(_) if branch.is_some() => Err(PlanError::EndsInBranch(step.to_owned())),
            Target::End(end) => match &end.result {
                Some(Source::Output { step: read, .. })
                    if !done.contains(&self.index[read.as_str()]) =>
                {
                    Err(PlanError::MayNotHaveRun {
                        step: format!("the end after step {step}"),
                        after: read.clone(),
                    })
                }
                _ => Ok(()),
            },
        }
    }

    /// A path in `branch` gets to the step `at`, which either joins the branch or goes on with it.
    fn arrive(
        &mut self,
        at: usize,
        branch: Option<Branch>,
        done: &HashSet<usize>,
    ) -> Result<(), PlanError> {
        let sure = match branch {
            Some((fork, nth)) if self.index[self.forks[fork].fork.join.as_str()] == at => {
                &mut self.forks[fork].joined[nth]
            }
            _ => {
                if self.branch[at].is_some_and(|other| other != branch) {
                    return Err(PlanError::SharedStep(self.steps[at].id.clone()));
                }
                self.branch[at] = Some(branch);
                &mut self.done[at]
            }
        };
        // Of several paths, only what each of them has run is sure.
        *sure = Some(match sure.take() {
            None => done.clone(),
            Some(before) => &before & done,
        });
        Ok(())
    }

    /// Joins the forks that end at the step `at`, once every path to it has been followed. Each
    /// of their branches has run by then, so what is sure in any of them is sure after the join.
    fn join(&mut self, at: usize) -> Result<(), PlanError> {
        // A fork inside a branch was met after the fork around it, and may join at the same step.
        for nth in (0..self.forks.len()).rev() {
            let forked = &self.forks[nth];
            if self.index[forked.fork.join.as_str()] != at {
                continue;
            }
            let mut done = HashSet::new();
            for (branch, joined) in forked.fork.branches.iter().zip(&forked.joined) {
                let Some(joined) = joined else {
                    return Err(PlanError::Unjoined {
                        branch: branch.clone(),
                        join: forked.fork.join.clone(),
                    });
                };
                done.extend(joined);
            }
            self.arrive(at, forked.within, &done)?;
        }
        Ok(())
    }

    /// Checks that no two steps that can run at the same time work in one worktree.
    fn check_worktrees(&self) -> Result<(), PlanError> {
        let mut users: HashMap<&str, Vec<usize>> = HashMap::new();
        for (at, step) in self.steps.iter().enumerate() {
            let Some(worktree) = &step.worktree else {
                continue;
            };
            let users = users.entry(worktree).or_default();
            if let Some(&other) = users.iter().find(|&&other| self.beside(at, other)) {
                return Err(PlanError::WorktreeShared {
                    worktree: worktree.clone(),
                    steps: [other, at].map(|at| self.steps[at].id.clone()),
                });
            }
            users.push(at);
        }
        Ok(())
    }

    /// Whether the steps are in different branches of one fork, wherever in them they are.
    fn beside(&self, one: usize, other: usize) -> bool {
        let others: HashMap<usize, usize> = self.branches(other).collect();
        self.branches(one)
            .any(|(fork, nth)| others.get(&fork).is_some_and(|&other| other != nth))
    }

    /// The branches the step is in, the innermost first.
    fn branches(&self, step: usize) -> impl Iterator<Item = Branch> {
        std::iter::successors(self.branch[step].flatten(), |&(fork, _)| {
            self.forks[fork].within
        })
    }
}

/// The steps a transition or the plan's start leads to, and what an end reads.
fn check_target(
    what: &str,
    target: &Target,
    known: &impl Fn(String, &str) -> Result<(), PlanError>,
) -> Result<(), PlanError> {
    match target {
        Target::Step(step) => known(what.to_owned(), step),
        Target::Fork(fork) if fork.branches.is_empty() => {
            Err(PlanError::NoBranches(what.to_owned()))
        }
        Target::Fork(fork) => fork
            .branches
            .iter()
            .chain([&fork.join])
            .try_for_each(|step| known(what.to_owned(), step)),
        Target::End(end) => match &end.result {
            Some(result) => check_source(what, result, known),
            None => Ok(()),
        },
    }
}

fn check_pools(step: &PlanStep) -> Result<(), PlanError> {
    if matches!(step.kind, StepKind::Ask | StepKind::Wait) && !step.pools.is_empty() {
        return Err(PlanError::PoolWhileWaiting(step.id.clone()));
    }
    let mut held = HashSet::new();
    for Pool { name, limit } in &step.pools {
        let (step, pool) = (step.id.clone(), name.clone());
        if name.trim().is_empty() || name.starts_with('@') || name.contains('/') || *limit == 0 {
            return Err(PlanError::BadPool { step, pool });
        }
        if !held.insert(name) {
            return Err(PlanError::PoolHeld { step, pool });
        }
    }
    Ok(())
}

/// A worktree's name goes into its branch's and its folder's, and never leads elsewhere.
fn check_worktree(step: &PlanStep) -> Result<(), PlanError> {
    let Some(worktree) = &step.worktree else {
        return Ok(());
    };
    if step.kind != StepKind::Agent {
        return Err(PlanError::WorktreeWithoutAgent(step.id.clone()));
    }
    let plain = |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-';
    if worktree.is_empty() || worktree.len() > WORKTREE_NAME_MAX || !worktree.bytes().all(plain) {
        return Err(PlanError::BadWorktree {
            step: step.id.clone(),
            worktree: worktree.clone(),
        });
    }
    Ok(())
}

/// A question's sources and references, its choices, and that each choice leads on.
fn check_ask(
    step: &PlanStep,
    ask: &Ask,
    reads: &impl Fn(&str, &Source) -> Result<(), PlanError>,
    known: &impl Fn(String, &str) -> Result<(), PlanError>,
) -> Result<(), PlanError> {
    let id = &step.id;
    reads(&format!("step {id}'s question title"), &ask.title)?;
    if let Some(text) = &ask.text {
        reads(&format!("step {id}'s question text"), text)?;
    }
    for reference in &ask.references {
        known(format!("step {id}'s question"), reference)?;
        if !step.after.contains(reference) {
            return Err(PlanError::Undeclared {
                step: id.clone(),
                read: reference.clone(),
            });
        }
    }
    if ask.choices.is_empty() {
        return Err(PlanError::NoChoices(id.clone()));
    }
    let mut values = HashSet::new();
    for choice in &ask.choices {
        if choice.value.trim().is_empty() || !values.insert(choice.value.as_str()) {
            return Err(PlanError::BadChoice {
                step: id.clone(),
                choice: choice.value.clone(),
            });
        }
        if let Some(approved) = &choice.approves {
            let what = format!("step {id}'s choice {}", choice.value);
            reads(&what, approved)?;
        }
    }
    let Transition::Branch { on, cases, .. } = &step.next else {
        return Err(PlanError::ChoicesUnmapped(id.clone()));
    };
    let mut mapped = HashSet::new();
    let each_once = cases.iter().all(|(value, _)| {
        value
            .as_str()
            .is_some_and(|value| values.contains(value) && mapped.insert(value))
    });
    if on != "/choice" || !each_once || mapped.len() != values.len() {
        return Err(PlanError::ChoicesUnmapped(id.clone()));
    }
    Ok(())
}

fn check_source(
    what: &str,
    source: &Source,
    known: &impl Fn(String, &str) -> Result<(), PlanError>,
) -> Result<(), PlanError> {
    if let Source::Output { step, .. } | Source::Maybe { step, .. } = source {
        known(what.to_owned(), step)?;
    }
    if let Source::Item(_) = source {
        return Err(PlanError::NoItem(what.to_owned()));
    }
    match source.pointer() {
        Some(pointer) => check_pointer(what, pointer),
        None => Ok(()),
    }
}

fn check_pointer(what: &str, pointer: &str) -> Result<(), PlanError> {
    if pointer.is_empty() || pointer.starts_with('/') {
        Ok(())
    } else {
        Err(PlanError::BadPointer {
            what: what.to_owned(),
            pointer: pointer.to_owned(),
        })
    }
}

/// A path of nodes that leads back to its first, if the graph has one.
fn find_cycle(edges: &[Vec<usize>]) -> Option<Vec<usize>> {
    #[derive(Clone, Copy, PartialEq)]
    enum Mark {
        New,
        Open,
        Done,
    }
    let mut marks = vec![Mark::New; edges.len()];
    for root in 0..edges.len() {
        if marks[root] != Mark::New {
            continue;
        }
        // The open path, each node with the next of its edges to follow.
        let mut path = vec![(root, 0)];
        marks[root] = Mark::Open;
        while let Some((node, edge)) = path.last_mut() {
            let node = *node;
            let Some(&to) = edges[node].get(*edge) else {
                marks[node] = Mark::Done;
                path.pop();
                continue;
            };
            *edge += 1;
            match marks[to] {
                Mark::Open => {
                    let from = path.iter().position(|(at, _)| *at == to).unwrap_or(0);
                    let mut cycle: Vec<usize> = path[from..].iter().map(|(at, _)| *at).collect();
                    cycle.push(to);
                    return Some(cycle);
                }
                Mark::New => {
                    marks[to] = Mark::Open;
                    path.push((to, 0));
                }
                Mark::Done => {}
            }
        }
    }
    None
}

/// The nodes reachable from `starts`, each after every reachable node with an edge to it. The
/// graph has no cycle.
fn reachable_order(starts: &[usize], next: &[Vec<usize>]) -> Vec<usize> {
    let mut reached = vec![false; next.len()];
    let mut stack = Vec::new();
    for &start in starts {
        if !reached[start] {
            reached[start] = true;
            stack.push(start);
        }
    }
    let mut ready = stack.clone();
    while let Some(node) = stack.pop() {
        for &to in &next[node] {
            if !reached[to] {
                reached[to] = true;
                stack.push(to);
            }
        }
    }
    let mut waiting = vec![0usize; next.len()];
    for (node, targets) in next.iter().enumerate() {
        if reached[node] {
            for &to in targets {
                waiting[to] += 1;
            }
        }
    }
    ready.retain(|&start| waiting[start] == 0);
    let mut order = Vec::new();
    while let Some(node) = ready.pop() {
        order.push(node);
        for &to in &next[node] {
            waiting[to] -= 1;
            if waiting[to] == 0 {
                ready.push(to);
            }
        }
    }
    order
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn plan(steps: Vec<PlanStep>) -> Plan {
        Plan::new(Target::step(&steps[0].id), steps)
    }

    fn step(id: &str) -> PlanStep {
        PlanStep::new(id, StepKind::Step, "test")
    }

    fn to(id: &str) -> Transition {
        Transition::To(Target::step(id))
    }

    /// Ask, check the answer, and either compare or stop.
    fn review() -> Plan {
        plan(vec![
            step("ask")
                .input("question", InputKind::Text, Source::input("/question"))
                .then(to("check")),
            step("check")
                .after("ask")
                .input("answer", InputKind::Text, Source::output("ask", "/answer"))
                .retryable()
                .then(Transition::Branch {
                    on: "/verdict".to_owned(),
                    cases: vec![(
                        json!("unclear"),
                        Target::End(End::new(Ending::Stopped).detail("No clear answer.")),
                    )],
                    otherwise: Target::step("compare"),
                }),
            step("compare")
                .after("ask")
                .then(Transition::To(Target::End(
                    End::new(Ending::Completed).result(Source::output("ask", "/answer")),
                ))),
        ])
    }

    #[test]
    fn a_plan_with_sequential_steps_and_a_branch_is_valid() {
        let plan = review();
        assert_eq!(plan.validate(), Ok(()));
        let check = plan.step("check").unwrap();
        assert_eq!(
            check.next.target(&json!({ "verdict": "unclear" })),
            &Target::End(End::new(Ending::Stopped).detail("No clear answer."))
        );
        assert_eq!(
            check.next.target(&json!({ "verdict": "clear" })),
            &Target::step("compare")
        );
        assert_eq!(check.next.target(&json!(null)), &Target::step("compare"));
    }

    #[test]
    fn plans_a_run_cannot_follow_are_refused() {
        let mut newer = review();
        newer.format = PLAN_FORMAT + 1;
        assert_eq!(
            newer.validate(),
            Err(PlanError::UnsupportedFormat(PLAN_FORMAT + 1))
        );

        let twice = plan(vec![step("a").then(to("a2")), step("a2"), step("a")]);
        assert_eq!(twice.validate(), Err(PlanError::DuplicateStep("a".into())));

        let missing = plan(vec![step("a").after("gone")]);
        assert_eq!(
            missing.validate(),
            Err(PlanError::UnknownStep {
                what: "step a's dependency".into(),
                step: "gone".into()
            })
        );
        let missing = plan(vec![step("a").then(to("gone"))]);
        assert!(matches!(
            missing.validate(),
            Err(PlanError::UnknownStep { .. })
        ));

        let cycle = plan(vec![
            step("a").then(to("b")),
            step("b").then(Transition::Branch {
                on: "/again".into(),
                cases: vec![(json!(true), Target::step("a"))],
                otherwise: Target::End(End::new(Ending::Completed)),
            }),
        ]);
        assert_eq!(
            cycle.validate(),
            Err(PlanError::Cycle(vec!["a".into(), "b".into(), "a".into()]))
        );
        // Two steps that each wait for the other never start.
        let waits = plan(vec![
            step("a").then(to("b")),
            step("b").after("c").then(to("c")),
            step("c"),
        ]);
        assert!(matches!(waits.validate(), Err(PlanError::Cycle(_))));

        let agent_retried = plan(vec![
            PlanStep::new("a", StepKind::Agent, "answer").retryable(),
        ]);
        assert_eq!(
            agent_retried.validate(),
            Err(PlanError::RetriedOutsideServer("a".into()))
        );
        let sleeps = plan(vec![PlanStep::new("a", StepKind::Sleep, "nap")]);
        assert!(matches!(
            sleeps.validate(),
            Err(PlanError::UnsupportedKind { .. })
        ));

        let orphan = plan(vec![step("a"), step("b")]);
        assert_eq!(orphan.validate(), Err(PlanError::Unreachable("b".into())));
    }

    #[test]
    fn only_steps_that_never_run_at_the_same_time_share_a_worktree() {
        let work = |id: &str, worktree: &str, next: Transition| {
            PlanStep::new(id, StepKind::Agent, "agent")
                .worktree(worktree)
                .then(next)
        };
        let end = || Transition::To(Target::End(End::new(Ending::Completed)));
        // `first`, then `a` and `b1` with `b2` after it at the same time, then `last`.
        let parallel = |a: &str, b1: &str, b2: &str| {
            Plan::new(
                Target::step("first"),
                vec![
                    work(
                        "first",
                        "shared",
                        Transition::To(Target::fork(&["a", "b1"], "last")),
                    ),
                    work("a", a, to("last")),
                    work("b1", b1, to("b2")),
                    work("b2", b2, to("last")),
                    work("last", "shared", end()),
                ],
            )
        };
        assert_eq!(parallel("shared", "b", "b").validate(), Ok(()));
        let shared = |one: &str, other: &str| {
            Err(PlanError::WorktreeShared {
                worktree: "shared".into(),
                steps: [one.into(), other.into()],
            })
        };
        assert_eq!(
            parallel("shared", "b", "shared").validate(),
            shared("a", "b2")
        );

        // A fork inside a branch runs beside the other branch as well.
        let mut nested = parallel("shared", "b", "b");
        nested.steps[2].next = Transition::To(Target::fork(&["c", "d"], "b2"));
        nested.steps.push(work("c", "c", to("b2")));
        nested.steps.push(work("d", "d", to("b2")));
        assert_eq!(nested.validate(), Ok(()));
        nested.steps[6].worktree = Some("shared".into());
        assert_eq!(nested.validate(), shared("a", "d"));

        // Of two ways to go on, a run takes one.
        let either = Plan::new(
            Target::step("first"),
            vec![
                work(
                    "first",
                    "shared",
                    Transition::Branch {
                        on: "/again".into(),
                        cases: vec![(json!(true), Target::step("a"))],
                        otherwise: Target::step("b"),
                    },
                ),
                work("a", "shared", end()),
                work("b", "shared", end()),
            ],
        );
        assert_eq!(either.validate(), Ok(()));
    }

    #[test]
    fn a_worktree_is_named_and_never_a_path() {
        let named = |kind: StepKind, worktree: &str| {
            plan(vec![PlanStep::new("a", kind, "work").worktree(worktree)]).validate()
        };
        assert_eq!(named(StepKind::Agent, "fix-2"), Ok(()));
        let long = "a".repeat(WORKTREE_NAME_MAX + 1);
        for path in [
            "", "..", "../mine", "/tmp", r"C:\mine", "a/b", "빌드", "Fix", &long,
        ] {
            assert_eq!(
                named(StepKind::Agent, path),
                Err(PlanError::BadWorktree {
                    step: "a".into(),
                    worktree: path.into()
                })
            );
        }
        assert_eq!(
            named(StepKind::Step, "fix"),
            Err(PlanError::WorktreeWithoutAgent("a".into()))
        );
    }

    #[test]
    fn a_step_only_reads_steps_that_ran_on_every_path_to_it() {
        let undeclared = plan(vec![
            step("a").then(to("b")),
            step("b").input("x", InputKind::Any, Source::output("a", "")),
        ]);
        assert_eq!(
            undeclared.validate(),
            Err(PlanError::Undeclared {
                step: "b".into(),
                read: "a".into()
            })
        );

        // `c` is reached from `a` directly when `a` says so, skipping `b`.
        let skipped = || {
            vec![
                step("a").then(Transition::Branch {
                    on: "/short".into(),
                    cases: vec![(json!(true), Target::step("c"))],
                    otherwise: Target::step("b"),
                }),
                step("b").then(to("c")),
            ]
        };
        let mut steps = skipped();
        steps.push(step("c").after("b"));
        assert_eq!(
            plan(steps).validate(),
            Err(PlanError::MayNotHaveRun {
                step: "c".into(),
                after: "b".into()
            })
        );
        let mut steps = skipped();
        steps.push(step("c").after("a"));
        assert_eq!(plan(steps).validate(), Ok(()));

        let mut steps = skipped();
        steps.push(step("c").then(Transition::To(Target::End(
            End::new(Ending::Completed).result(Source::output("b", "")),
        ))));
        assert!(matches!(
            plan(steps).validate(),
            Err(PlanError::MayNotHaveRun { .. })
        ));
    }

    #[test]
    fn a_step_reads_what_only_one_way_to_it_produced_when_the_run_came_that_way() {
        // `a` leads to `c` directly, or by way of `b`.
        let asked = Source::maybe("b", "/reason");
        let two_ways = plan(vec![
            step("a").then(Transition::Branch {
                on: "/short".into(),
                cases: vec![(json!(true), Target::step("c"))],
                otherwise: Target::step("b"),
            }),
            step("b").then(to("c")),
            step("c").input("reason", InputKind::Any, asked.clone()),
        ]);
        assert_eq!(two_ways.validate(), Ok(()));
        let mut outputs = HashMap::from([("a".to_owned(), json!({}))]);
        let read = |outputs: &HashMap<String, Value>| asked.resolve(&Value::Null, outputs);
        assert_eq!(read(&outputs), Ok(Value::Null));
        outputs.insert("b".to_owned(), json!({ "reason": "Shorter." }));
        assert_eq!(read(&outputs), Ok(json!("Shorter.")));

        // One that only comes later would never be there.
        let backwards = plan(vec![
            step("a")
                .input("reason", InputKind::Any, asked.clone())
                .then(to("b")),
            step("b"),
        ]);
        assert!(matches!(backwards.validate(), Err(PlanError::Cycle(_))));
        let missing = plan(vec![step("a").input("reason", InputKind::Any, asked)]);
        assert!(matches!(
            missing.validate(),
            Err(PlanError::UnknownStep { .. })
        ));
    }

    fn ended() -> Transition {
        Transition::To(Target::End(End::new(Ending::Completed)))
    }

    /// `a` and `b` side by side, `a` checked by `a2` when it asks for that, then `join`, which
    /// reads both.
    fn branches() -> Plan {
        Plan::new(
            Target::fork(&["a", "b"], "join"),
            vec![
                step("a").then(Transition::Branch {
                    on: "/check".into(),
                    cases: vec![(json!(true), Target::step("a2"))],
                    otherwise: Target::step("join"),
                }),
                step("a2").after("a").then(to("join")),
                step("b").then(to("join")),
                step("join")
                    .after("a")
                    .after("b")
                    .input("a", InputKind::Any, Source::output("a", ""))
                    .input("b", InputKind::Any, Source::output("b", "")),
            ],
        )
    }

    #[test]
    fn a_join_waits_for_whichever_path_each_branch_takes() {
        let plan = branches();
        assert_eq!(plan.validate(), Ok(()));
        let ready = |outputs: &[(&str, Value)]| {
            let outputs = outputs
                .iter()
                .map(|(step, output)| ((*step).to_owned(), output.clone()))
                .collect();
            match plan.next(&outputs) {
                Next::Steps(steps) => steps.iter().map(|step| step.id.clone()).collect(),
                Next::End(_) => vec!["the end".to_owned()],
            }
        };
        let (plain, checked) = (json!({}), json!({ "check": true }));
        assert_eq!(ready(&[]), ["a", "b"]);
        assert_eq!(ready(&[("b", json!(1))]), ["a"]);
        // The branch that got to the join waits there for the other, by the path it takes.
        assert_eq!(ready(&[("a", plain.clone())]), ["b"]);
        assert_eq!(ready(&[("a", checked.clone()), ("b", json!(1))]), ["a2"]);
        assert_eq!(ready(&[("a", plain), ("b", json!(1))]), ["join"]);
        let all = [("a", checked), ("a2", json!(2)), ("b", json!(1))];
        assert_eq!(ready(&all), ["join"]);
        let ended: Vec<_> = all.into_iter().chain([("join", json!(3))]).collect();
        assert_eq!(ready(&ended), ["the end"]);

        // A fork inside a branch may join where the branch does, and reads as one more branch.
        let mut nested = branches();
        nested.steps[2] = step("b").then(Transition::To(Target::fork(&["c", "d"], "join")));
        nested.steps[3] = nested.steps[3].clone().after("d");
        nested.steps.push(step("c").then(to("join")));
        nested.steps.push(step("d").after("b").then(to("join")));
        assert_eq!(nested.validate(), Ok(()));
        let outputs = ["a", "b", "c"]
            .map(|step| (step.to_owned(), json!({})))
            .into();
        assert_eq!(
            nested.next(&outputs),
            Next::Steps(vec![nested.step("d").unwrap()])
        );
    }

    #[test]
    fn branches_that_are_not_independent_or_do_not_join_are_refused() {
        let with = |change: &dyn Fn(&mut Plan)| {
            let mut plan = branches();
            change(&mut plan);
            plan.validate()
        };
        // An end inside a branch would end the run whatever the other does.
        assert_eq!(
            with(&|plan| plan.steps[2].next = ended()),
            Err(PlanError::EndsInBranch("b".into()))
        );
        // Both branches would run the step.
        assert_eq!(
            with(&|plan| plan.steps[2].next = to("a2")),
            Err(PlanError::SharedStep("a2".into()))
        );
        assert_eq!(
            with(&|plan| plan.start = Target::fork(&["a", "a"], "join")),
            Err(PlanError::Unreachable("b".into()))
        );
        // A branch cannot read what the one beside it may not have done yet.
        assert_eq!(
            with(&|plan| plan.steps[2].after.push("a".into())),
            Err(PlanError::MayNotHaveRun {
                step: "b".into(),
                after: "a".into()
            })
        );
        // Nor can the join read a step that only one of a branch's paths runs.
        assert_eq!(
            with(&|plan| plan.steps[3].after.push("a2".into())),
            Err(PlanError::MayNotHaveRun {
                step: "join".into(),
                after: "a2".into()
            })
        );
        assert_eq!(
            with(&|plan| plan.start = Target::fork(&[], "join")),
            Err(PlanError::NoBranches("the start".into()))
        );
        assert!(matches!(
            with(&|plan| plan.start = Target::fork(&["a", "b"], "gone")),
            Err(PlanError::UnknownStep { .. })
        ));
        // `b` forks past the step that joins its own branch.
        assert_eq!(
            with(&|plan| {
                plan.steps[2].next = Transition::To(Target::fork(&["c"], "last"));
                plan.steps[3].next = to("last");
                plan.steps[3].after.clear();
                plan.steps[3].inputs.clear();
                plan.steps.push(step("c").then(to("join")));
                plan.steps.push(step("last"));
            }),
            Err(PlanError::Unjoined {
                branch: "b".into(),
                join: "join".into()
            })
        );
    }

    #[test]
    fn a_step_takes_each_pool_once_and_a_question_takes_none() {
        let check = |step: PlanStep| plan(vec![step]).validate();
        let pools = step("a").pool("builds", 2).pool("tests", 1);
        assert_eq!(check(pools.clone()), Ok(()));
        // It would wait for the place it holds itself, whatever the limits.
        assert_eq!(
            check(pools.pool("builds", 4)),
            Err(PlanError::PoolHeld {
                step: "a".into(),
                pool: "builds".into()
            })
        );
        // The places for agents are every agent step's already.
        for (name, limit) in [("@agents", 1), ("a/b", 1), (" ", 1), ("builds", 0)] {
            assert_eq!(
                check(step("a").pool(name, limit)),
                Err(PlanError::BadPool {
                    step: "a".into(),
                    pool: name.into()
                })
            );
        }
        let mut asks = approval(
            ship_or_not(),
            Transition::choices(
                vec![("ship", Target::step("publish")), ("hold", unanswered())],
                unanswered(),
            ),
        );
        asks.steps[1].pools.push(Pool::new("builds", 1));
        assert_eq!(
            asks.validate(),
            Err(PlanError::PoolWhileWaiting("decide".into()))
        );
        assert_eq!(review().agent_limit(0).validate(), Err(PlanError::NoAgents));
    }

    #[test]
    fn the_server_publishes_only_what_a_choice_right_before_approved() {
        let asked = |ship: Choice| {
            let choices = vec![ship, Choice::new("hold")];
            let mut plan = approval(
                Ask::new(Source::Value(json!("Ship it?")), choices),
                Transition::choices(
                    vec![("ship", Target::step("publish")), ("hold", unanswered())],
                    unanswered(),
                ),
            );
            plan.steps[2].publishes = true;
            plan
        };
        let refused = Err(PlanError::Unconfirmed("publish".into()));
        let approved = asked(Choice::new("ship").approves(Source::output("draft", "")));
        assert_eq!(approved.validate(), Ok(()));
        assert_eq!(asked(Choice::new("ship")).validate(), refused);

        // No other way leads there: not a question no one answered, another choice, the start,
        // another step, nor the end of branches beside each other.
        let with = |change: &dyn Fn(&mut Plan)| {
            let mut plan = approved.clone();
            change(&mut plan);
            plan.validate()
        };
        let lead = |plan: &mut Plan, unanswered: Target, hold: Target| {
            plan.steps[1].next = Transition::choices(
                vec![("ship", Target::step("publish")), ("hold", hold)],
                unanswered,
            );
        };
        let publish = || Target::step("publish");
        assert_eq!(with(&|plan| lead(plan, publish(), unanswered())), refused);
        assert_eq!(with(&|plan| lead(plan, unanswered(), publish())), refused);
        assert_eq!(with(&|plan| plan.start = publish()), refused);
        assert_eq!(with(&|plan| plan.steps[0].next = to("publish")), refused);
        assert_eq!(
            with(&|plan| {
                plan.steps[1].next = Transition::choices(
                    vec![
                        ("ship", Target::fork(&["note"], "publish")),
                        ("hold", unanswered()),
                    ],
                    unanswered(),
                );
                plan.steps.push(step("note").then(to("publish")));
            }),
            refused
        );
        // What an agent may do is up to its access, which is shown before a start.
        let agent = with(&|plan| {
            plan.steps[2].kind = StepKind::Agent;
            lead(plan, publish(), publish());
        });
        assert_eq!(agent, Ok(()));
    }

    /// Draft, then ask whether to ship it, with `next` as the question's transition.
    fn approval(ask: Ask, next: Transition) -> Plan {
        plan(vec![
            step("draft").then(to("decide")),
            PlanStep::ask("decide", ask).after("draft").then(next),
            step("publish"),
        ])
    }

    fn ship_or_not() -> Ask {
        Ask::new(
            Source::Value(json!("Ship it?")),
            vec![Choice::new("ship"), Choice::new("hold").require_reason()],
        )
        .text(Source::output("draft", "/text"))
        .reference("draft")
    }

    fn unanswered() -> Target {
        Target::End(End::new(Ending::Skipped))
    }

    #[test]
    fn a_question_leads_on_from_every_choice_and_from_no_answer() {
        let each = || {
            Transition::choices(
                vec![
                    ("ship", Target::step("publish")),
                    ("hold", Target::End(End::new(Ending::Stopped))),
                ],
                unanswered(),
            )
        };
        let valid = approval(ship_or_not(), each());
        assert_eq!(valid.validate(), Ok(()));
        let decide = valid.step("decide").unwrap();
        assert_eq!(
            decide.next.target(&json!({ "choice": "ship" })),
            &Target::step("publish")
        );
        // Withdrawn or expired, an outcome has no choice, so it never takes a choice's path.
        assert_eq!(
            decide.next.target(&json!({ "outcome": "withdrawn" })),
            &unanswered()
        );

        let unmapped = |next| approval(ship_or_not(), next).validate();
        let missing = Transition::choices(vec![("ship", Target::step("publish"))], unanswered());
        let extra = Transition::choices(
            vec![
                ("ship", Target::step("publish")),
                ("hold", unanswered()),
                ("merge", Target::step("publish")),
            ],
            unanswered(),
        );
        let twice = Transition::choices(
            vec![
                ("ship", Target::step("publish")),
                ("ship", unanswered()),
                ("hold", unanswered()),
            ],
            unanswered(),
        );
        let elsewhere = Transition::Branch {
            on: "/outcome".into(),
            cases: vec![
                (json!("ship"), Target::step("publish")),
                (json!("hold"), unanswered()),
            ],
            otherwise: unanswered(),
        };
        for next in [missing, extra, twice, elsewhere, to("publish")] {
            assert_eq!(
                unmapped(next),
                Err(PlanError::ChoicesUnmapped("decide".into()))
            );
        }
    }

    #[test]
    fn questions_a_run_cannot_put_are_refused() {
        let check = |ask: Ask| {
            let cases = ask
                .choices
                .iter()
                .map(|choice| (choice.value.clone(), unanswered()))
                .collect::<Vec<_>>();
            let next = Transition::choices(
                cases
                    .iter()
                    .map(|(value, target)| (value.as_str(), target.clone()))
                    .collect(),
                Target::step("publish"),
            );
            approval(ask, next).validate()
        };
        let mut none = ship_or_not();
        none.choices.clear();
        assert_eq!(check(none), Err(PlanError::NoChoices("decide".into())));
        let mut twice = ship_or_not();
        twice.choices.push(Choice::new("ship"));
        assert!(matches!(check(twice), Err(PlanError::BadChoice { .. })));
        let mut blank = ship_or_not();
        blank.choices.push(Choice::new(" "));
        assert!(matches!(check(blank), Err(PlanError::BadChoice { .. })));

        // What a question reads or refers to comes from steps it runs after.
        let read = |ask: Ask| {
            plan(vec![
                step("draft").then(to("other")),
                step("other").then(to("decide")),
                PlanStep::ask("decide", ask)
                    .after("draft")
                    .then(Transition::choices(
                        vec![("ship", unanswered()), ("hold", unanswered())],
                        unanswered(),
                    )),
            ])
            .validate()
        };
        let undeclared = Err(PlanError::Undeclared {
            step: "decide".into(),
            read: "other".into(),
        });
        assert_eq!(read(ship_or_not().reference("other")), undeclared);
        assert_eq!(
            read(ship_or_not().text(Source::output("other", ""))),
            undeclared
        );

        let bare = plan(vec![PlanStep::new("a", StepKind::Ask, "ask")]);
        assert_eq!(bare.validate(), Err(PlanError::QuestionKind("a".into())));
        let mut not_ask = step("a");
        not_ask.ask = Some(ship_or_not());
        assert_eq!(
            plan(vec![not_ask]).validate(),
            Err(PlanError::QuestionKind("a".into()))
        );
    }

    #[test]
    fn inputs_resolve_from_the_run_and_completed_steps() {
        let outputs = HashMap::from([("ask".to_owned(), json!({ "answer": "yes" }))]);
        let input = json!({ "question": "why" });
        assert_eq!(
            Source::input("/question").resolve(&input, &outputs),
            Ok(json!("why"))
        );
        assert_eq!(
            Source::output("ask", "/answer").resolve(&input, &outputs),
            Ok(json!("yes"))
        );
        assert!(Source::input("/missing").resolve(&input, &outputs).is_err());
        assert!(
            Source::output("other", "")
                .resolve(&input, &outputs)
                .is_err()
        );
        assert!(InputKind::Text.admits(&json!("yes")));
        assert!(!InputKind::Text.admits(&json!(1)));
        assert!(InputKind::Any.admits(&json!(null)));
    }
}
