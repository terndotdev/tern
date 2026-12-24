//! Steps that work through a list ([`Each`]), one agent for each item.
//!
//! - A plan is known before its run starts and the list is not, so the plan names one step for the
//!   whole of it, with the most items it can have. Once an earlier step has produced the list, the
//!   step stands for its workers: a step for each item, named for it and a number ([`Worker`]).
//! - The workers are not stored. [`Plan::unfolded`] makes them from the plan and what the run's
//!   steps have produced, which its checkpoints keep, so a restarted server gets the same steps by
//!   the same ids, and finds their records under those.
//! - They run beside each other as the branches of a fork do, [so many](Each::at_once) at once in
//!   the order of the list, and lead to the step after them once all have completed.
//! - What they produced is then the output of the step they stand for: [`WORKERS`], in the order of
//!   the list and not of who finished first.

use std::collections::HashMap;

use serde_json::{Value, json};

use super::{Plan, PlanError, PlanStep, Source, Target, Transition, WORKTREE_NAME_MAX};
use crate::StepKind;
use crate::returns::RETURNS;

/// How many workers a step can become, for whoever approves a workflow to count on.
pub const WORKERS_MAX: u32 = 20;
/// How long the longest number after a worker's name is, with its hyphen.
const NUMBER_MAX: usize = 3;

/// The field of what a step with workers produced that has the output of each.
pub const WORKERS: &str = "workers";
/// The field with the name of the worktree of each, when they have their own.
pub const WORKTREES: &str = "worktrees";

/// The list a step works through.
#[derive(Debug, Clone, PartialEq)]
pub struct Each {
    /// The step that produces the list, and where in its output that is.
    pub step: String,
    pub pointer: String,
    /// The most items the list can have.
    pub most: u32,
    /// How many of the workers are at work at once; the server's own limit of agents applies
    /// beside it. `None` for that limit alone.
    pub at_once: Option<u32>,
    /// Each worker has a worktree of its own, named as the worker is.
    pub own_worktrees: bool,
    /// The workers' ids, once the list is there ([`Plan::unfolded`]).
    pub workers: Option<Vec<String>>,
}

/// Which of a step's workers a step is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Worker {
    /// The step that worked through the list.
    pub of: String,
    /// From 1, in the order of the list.
    pub number: u32,
}

impl Each {
    /// The workers that are at work or can start, once they are known: the first of the list that
    /// have not completed, so one starts whenever one before it ends.
    pub(super) fn open(&self, outputs: &HashMap<String, Value>) -> Option<Vec<&str>> {
        let workers = self.workers.as_ref()?.iter().map(String::as_str);
        let open = workers.filter(|worker| !outputs.contains_key(*worker));
        let most = self.at_once.unwrap_or(u32::MAX);
        Some((0..most).zip(open).map(|(_, worker)| worker).collect())
    }
}

impl PlanStep {
    /// Works through a list, which the step it names has produced by then.
    pub fn each(mut self, each: Each) -> Self {
        self.after.push(each.step.clone());
        self.each = Some(each);
        self
    }

    /// The steps it becomes, once the list it works through is in `outputs`.
    fn workers(&self, outputs: &HashMap<String, Value>) -> Option<Vec<Self>> {
        let each = self.each.as_ref().filter(|each| each.workers.is_none())?;
        let list = outputs
            .get(&each.step)?
            .pointer(&each.pointer)?
            .as_array()?;
        let workers = (1..).zip(list).map(|(number, _)| {
            let id = format!("{}-{number}", self.id);
            let mut worker = Self {
                worktree: each.own_worktrees.then(|| id.clone()),
                id,
                each: None,
                worker: Some(Worker {
                    of: self.id.clone(),
                    number,
                }),
                ..self.clone()
            };
            for input in &mut worker.inputs {
                if let Source::Item(pointer) = &input.from {
                    let item = format!("{}/{}{pointer}", each.pointer, number - 1);
                    input.from = Source::output(&each.step, &item);
                }
            }
            worker
        });
        Some(workers.collect())
    }
}

impl Plan {
    /// The plan as it stands past the steps that have completed with `outputs`: with the workers of
    /// each step whose list is known, and in `outputs` what such a step produced once all of its
    /// workers have completed. It is the same plan whenever the outputs are the same.
    pub fn unfolded(mut self, outputs: &mut HashMap<String, Value>) -> Self {
        let mut steps = Vec::new();
        for mut step in std::mem::take(&mut self.steps) {
            let workers = step.workers(outputs);
            if let (Some(each), Some(workers)) = (&mut step.each, &workers) {
                if let Some(output) = gathered(workers, outputs) {
                    outputs.insert(step.id.clone(), output);
                }
                let ids = workers.iter().map(|worker| worker.id.clone());
                each.workers = Some(ids.collect());
            }
            steps.push(step);
            steps.extend(workers.into_iter().flatten());
        }
        self.steps = steps;
        // A question links the thread each worker has, since the step itself has none.
        for at in 0..self.steps.len() {
            let Some(ask) = &self.steps[at].ask else {
                continue;
            };
            let references = ask.references.iter();
            let references = references
                .flat_map(|step| self.standing_for(step))
                .collect();
            if let Some(ask) = &mut self.steps[at].ask {
                ask.references = references;
            }
        }
        self
    }

    /// The steps to show where the plan names `step`: its workers once they are known, and itself
    /// until then or when it works through no list.
    fn standing_for(&self, step: &str) -> Vec<String> {
        let each = self.step(step).and_then(|step| step.each.as_ref());
        match each.and_then(|each| each.workers.as_ref()) {
            Some(workers) => workers.clone(),
            None => vec![step.to_owned()],
        }
    }

    /// The steps `target` leads to at once, with the workers in place of the step they stand for.
    /// Past one whose list has nothing in it, that is the step after it.
    pub fn leads(&self, target: &Target) -> Vec<String> {
        let mut steps: Vec<String> = Vec::new();
        for step in target.steps() {
            let standing = self.standing_for(step);
            let led = match self.step(step).map(|step| &step.next) {
                Some(Transition::To(next)) if standing.is_empty() => self.leads(next),
                _ => standing,
            };
            for step in led {
                if !steps.contains(&step) {
                    steps.push(step);
                }
            }
        }
        steps
    }

    /// Checks the steps that work through lists.
    pub(super) fn check_lists(&self) -> Result<(), PlanError> {
        for step in &self.steps {
            let Some(each) = &step.each else {
                continue;
            };
            let from = self.step(&each.step);
            let why = if step.kind != StepKind::Agent {
                "only an agent step does"
            } else if from.is_some_and(|from| from.each.is_some()) {
                "its list is from a step that works through one itself"
            } else if !matches!(step.next, Transition::To(Target::Step(_))) {
                "it leads to something else than the one step that waits for all of it"
            } else if !(1..=WORKERS_MAX).contains(&each.most) {
                "its list can have no items, or more than tern starts agents for"
            } else if each.at_once == Some(0) {
                "none of its agents would ever start"
            } else if step.id.len() + NUMBER_MAX > WORKTREE_NAME_MAX {
                "its id is too long for the numbers that follow it"
            } else if step.worktree.is_some() {
                "all of it would work in one worktree at the same time"
            } else {
                self.check_names(step)?;
                continue;
            };
            return Err(PlanError::BadList {
                step: step.id.clone(),
                why,
            });
        }
        Ok(())
    }

    /// Checks that nothing else has a name that a worker of `step` can get.
    fn check_names(&self, step: &PlanStep) -> Result<(), PlanError> {
        let is_worker = |name: &&String| {
            let number = name.strip_prefix(&step.id);
            let number = number.and_then(|rest| rest.strip_prefix('-'));
            number.is_some_and(|number| {
                !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit())
            })
        };
        let names = self.steps.iter();
        let mut names = names.flat_map(|other| [Some(&other.id), other.worktree.as_ref()]);
        match names.find_map(|name| name.filter(is_worker)) {
            Some(name) => Err(PlanError::WorkerName {
                name: name.clone(),
                step: step.id.clone(),
            }),
            None => Ok(()),
        }
    }
}

/// What the `workers` produced together, once all of them have completed.
fn gathered(workers: &[PlanStep], outputs: &HashMap<String, Value>) -> Option<Value> {
    let done: Option<Vec<&Value>> = workers
        .iter()
        .map(|worker| outputs.get(&worker.id))
        .collect();
    let done = done?;
    let returned: Vec<&Value> = done.iter().filter_map(|done| done.get(RETURNS)).collect();
    let worktrees: Vec<&String> = workers
        .iter()
        .filter_map(|worker| worker.worktree.as_ref())
        .collect();
    Some(json!({ WORKERS: done, RETURNS: returned, WORKTREES: worktrees }))
}

#[cfg(test)]
#[path = "fan_out_tests.rs"]
mod tests;
