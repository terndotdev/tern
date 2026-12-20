//! A workflow's execution plan: the whole graph of a run, known before it starts.
//!
//! One of tern's templates builds a plan from a run's inputs, and the same template version builds
//! the same plan again when the run is resumed, so a plan is never stored. A plan names its steps
//! by ids that stay the same across a restart, since each step's record is kept under its id.
//!
//! A run starts at the plan's first step. When a step completes, its transition picks the next step
//! or how the run ends, by the step's own output where it branches. A step reads the run's inputs
//! and the outputs of the steps it depends on, each checked against the type it declares before
//! the step starts. Steps run one after another; independent branches come later (#1178).
//!
//! An ask step puts a question to a person and goes on by the choice they make. Its transition
//! names a step or an end for every choice, and one more for a question that ends unanswered,
//! withdrawn or expired, so not answering never takes a path a choice takes.
//!
//! [`Plan::validate`] refuses a plan before any run starts from it: an unsupported format,
//! duplicate ids, a reference to a step that does not exist, a cycle, a step no path reaches, a
//! step that reads a step that may not have run before it, or a question whose choices its
//! transition does not each lead from.

use std::collections::{HashMap, HashSet};
use std::fmt;

use serde_json::Value;

use super::{Outcome, StepKind};

/// The plan format this version of tern carries out.
pub const PLAN_FORMAT: u32 = 1;

#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    /// [`PLAN_FORMAT`] for a plan this version of tern builds.
    pub format: u32,
    /// The id of the step a run starts with.
    pub start: String,
    pub steps: Vec<PlanStep>,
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
    /// step that does the same thing however many times it runs.
    pub retryable: bool,
    /// The question an ask step puts to a person; `None` for every other kind.
    pub ask: Option<Ask>,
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
            ask: None,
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

    pub fn then(mut self, next: Transition) -> Self {
        self.next = next;
        self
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
    pub description: Option<String>,
    /// Picking it needs a reason, which the answer must give.
    pub require_reason: bool,
}

impl Choice {
    pub fn new(value: &str) -> Self {
        Self {
            value: value.to_owned(),
            description: None,
            require_reason: false,
        }
    }

    pub fn description(mut self, description: &str) -> Self {
        self.description = Some(description.to_owned());
        self
    }

    pub fn require_reason(mut self) -> Self {
        self.require_reason = true;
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

    fn pointer(&self) -> Option<&str> {
        match self {
            Self::Value(_) => None,
            Self::Input(pointer) | Self::Output { pointer, .. } => Some(pointer),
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
            Self::Output { step, pointer } => outputs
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
    End(End),
}

impl Target {
    pub fn step(id: &str) -> Self {
        Self::Step(id.to_owned())
    }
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
    /// Only an internal step runs again by itself.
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
        }
    }
}

impl std::error::Error for PlanError {}

impl Plan {
    pub fn step(&self, id: &str) -> Option<&PlanStep> {
        self.steps.iter().find(|step| step.id == id)
    }

    /// Checks everything a run of the plan relies on, before one starts.
    pub fn validate(&self) -> Result<(), PlanError> {
        if self.format != PLAN_FORMAT {
            return Err(PlanError::UnsupportedFormat(self.format));
        }
        if self.steps.is_empty() {
            return Err(PlanError::NoSteps);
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
        known("the start".to_owned(), &self.start)?;
        for step in &self.steps {
            self.check_step(step, &known)?;
        }
        self.check_order()
    }

    fn check_step(
        &self,
        step: &PlanStep,
        known: &impl Fn(String, &str) -> Result<(), PlanError>,
    ) -> Result<(), PlanError> {
        let id = &step.id;
        // What the step reads is checked, and was produced by a step it runs after.
        let reads = |what: &str, source: &Source| {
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
        if !matches!(step.kind, StepKind::Step | StepKind::Agent | StepKind::Ask) {
            return Err(PlanError::UnsupportedKind {
                step: id.clone(),
                kind: step.kind,
            });
        }
        if step.retryable && step.kind != StepKind::Step {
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
            match target {
                Target::Step(next) => known(format!("step {id}'s transition"), next)?,
                Target::End(end) => {
                    if let Some(result) = &end.result {
                        check_source(&format!("step {id}'s end"), result, known)?;
                    }
                }
            }
        }
        Ok(())
    }

    /// Cycles, reachability, and that what each step reads has run on every path to it.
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
                    .filter_map(|target| match target {
                        Target::Step(id) => Some(index[id.as_str()]),
                        Target::End(_) => None,
                    })
                    .collect()
            })
            .collect();
        // A dependency comes before its step as surely as a transition does.
        let mut edges = next.clone();
        for (at, step) in self.steps.iter().enumerate() {
            for after in &step.after {
                edges[index[after.as_str()]].push(at);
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
        let start = index[self.start.as_str()];
        let order = reachable_order(start, &next);
        if let Some(unreached) = (0..self.steps.len()).find(|at| !order.contains(at)) {
            return Err(PlanError::Unreachable(self.steps[unreached].id.clone()));
        }
        let mut done: Vec<Option<HashSet<usize>>> = vec![None; self.steps.len()];
        done[start] = Some(HashSet::new());
        for &at in &order {
            let mut after_this = done[at].clone().unwrap_or_default();
            after_this.insert(at);
            let step = &self.steps[at];
            for after in &step.after {
                if !done[at]
                    .as_ref()
                    .is_some_and(|done| done.contains(&index[after.as_str()]))
                {
                    return Err(PlanError::MayNotHaveRun {
                        step: step.id.clone(),
                        after: after.clone(),
                    });
                }
            }
            for target in step.next.targets() {
                match target {
                    Target::Step(id) => {
                        let slot = &mut done[index[id.as_str()]];
                        *slot = Some(match slot.take() {
                            None => after_this.clone(),
                            Some(before) => &before & &after_this,
                        });
                    }
                    Target::End(end) => {
                        if let Some(Source::Output { step: read, .. }) = &end.result
                            && !after_this.contains(&index[read.as_str()])
                        {
                            return Err(PlanError::MayNotHaveRun {
                                step: format!("the end after step {}", step.id),
                                after: read.clone(),
                            });
                        }
                    }
                }
            }
        }
        Ok(())
    }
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
    if let Source::Output { step, .. } = source {
        known(what.to_owned(), step)?;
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

/// The nodes reachable from `start`, each after every reachable node with an edge to it. The
/// graph has no cycle.
fn reachable_order(start: usize, next: &[Vec<usize>]) -> Vec<usize> {
    let mut reached = vec![false; next.len()];
    let mut stack = vec![start];
    reached[start] = true;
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
    let mut ready = vec![start];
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
        Plan {
            format: PLAN_FORMAT,
            start: steps[0].id.clone(),
            steps,
        }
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
