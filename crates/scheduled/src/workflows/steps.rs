//! The steps of a run in the order of its plan, and how far each is.

use std::collections::HashSet;

use jiff::Timestamp;
use serde_json::Value;
use tern_protocol::workflow::{
    WorkflowAgentLock, WorkflowFanOut, WorkflowPath, WorkflowPlan, WorkflowPlanStep, WorkflowRun,
    WorkflowRunDetail, WorkflowRunStatus, WorkflowStep, WorkflowStepKind, WorkflowStepStatus,
};

use super::has_ended;
use super::names::number;

/// The steps of tern's own workflows that go on with the work of another one
/// under a name of their own, each as its workflow, its name and the other's:
/// the implementation fixes what a review found
/// (`crates/server-scheduled/src/workflows/templates/implement_review.rs`).
const GOES_ON_AS: &[(&str, &str, &str)] = &[("implement-review", "fix", "implement")];

/// How far a step is, as one word says it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StepState {
    /// The run has not come to it yet.
    Pending,
    /// It waits for a place among the steps the server lets work at once.
    Queued,
    /// It was in line when the run was paused, and gets no place until the run
    /// is resumed.
    Paused,
    Working,
    /// On a signal, a time or a place, with no one at work.
    Waiting,
    /// It asks a person.
    NeedsYou,
    Completed,
    Failed,
    /// The server lost sight of it, so a person checks what it did.
    Interrupted,
    /// The run ended while it was under way.
    Ended,
    /// The run ended without coming to it, or went on another way.
    NeverRan,
    /// A status a newer server added.
    Unknown,
}

/// A step the plan has, or that the run has come to.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Step<'a> {
    pub name: &'a str,
    pub kind: WorkflowStepKind,
    pub state: StepState,
    /// What the plan says of it. `None` when the server lacks the plan.
    pub planned: Option<&'a WorkflowPlanStep>,
    /// What came of it. `None` when the run has not come to it.
    pub taken: Option<&'a WorkflowStep>,
}

/// Whether an agent step takes another agent now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepAgent {
    /// It does: it has not started.
    Open,
    /// Only as it is tried again: it failed or was interrupted, which paused
    /// the run.
    OnRetry,
    Locked(WorkflowAgentLock),
}

/// The agents that work through a list, one on each of its items.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Workers {
    /// The list is not there yet, and can have so many items.
    UpTo(u32),
    /// Each has a step of its own.
    InAll(u32),
}

/// What a step produced, for a person to read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Produced<'a> {
    /// What an agent said, or the server of what others did, in Markdown.
    Words(&'a str),
    /// A value, or each field of one on a line.
    Data(String),
}

impl<'a> Step<'a> {
    /// Whether it has started and is yet to end.
    pub fn is_under_way(&self) -> bool {
        matches!(
            self.state,
            StepState::Queued
                | StepState::Paused
                | StepState::Working
                | StepState::Waiting
                | StepState::NeedsYou
        )
    }

    /// Whether it takes another agent now, in `run`. `None` for one no agent
    /// does or that the run no longer comes to, and from an older server, which
    /// changes none.
    pub fn agent(&self, run: &WorkflowRun) -> Option<StepAgent> {
        let planned = self.planned?;
        match planned.agent_lock {
            Some(WorkflowAgentLock::Failed) if run.status == WorkflowRunStatus::Paused => {
                Some(StepAgent::OnRetry)
            }
            Some(lock) => Some(StepAgent::Locked(lock)),
            // The server leaves out that the run went another way.
            None => (planned.agent_editable && self.state != StepState::NeverRan)
                .then_some(StepAgent::Open),
        }
    }

    /// The list it works through, or is one of the workers for.
    fn fan_out(&self) -> Option<&'a WorkflowFanOut> {
        self.planned?.fan_out.as_ref()
    }

    /// How many work through that list, by the `plan` the step is of, and how
    /// many of them at once where that is fewer. The server can let fewer still.
    pub fn workers(&self, plan: &WorkflowPlan) -> Option<(Workers, Option<u32>)> {
        let list = self.fan_out()?;
        let steps = plan.steps.iter();
        let steps = steps.filter_map(|step| step.fan_out.as_ref());
        let known = steps.filter(|other| other.step == list.step && other.worker.is_some());
        let (workers, count) = match list.worker {
            None => (Workers::UpTo(list.most), list.most),
            Some(_) => {
                let count = u32::try_from(known.count()).unwrap_or(u32::MAX);
                (Workers::InAll(count), count)
            }
        };
        Some((workers, list.at_once.filter(|at_once| *at_once < count)))
    }

    /// From when to when its latest attempt went on, which is `now` while it
    /// is under way. `None` when it has not started, and when the server did
    /// not say when it ended.
    pub fn span(&self, run: &WorkflowRun, now: Timestamp) -> Option<(Timestamp, Timestamp)> {
        let taken = self.taken?;
        // The last step of a run that just ended can still be under way in it.
        let ended = taken.ended_at.as_deref().or(run.ended_at.as_deref());
        let until = match ended {
            Some(at) => at.parse().ok()?,
            None if self.is_under_way() => now,
            None => return None,
        };
        Some((taken.started_at.parse().ok()?, until))
    }

    /// What it produced. `None` when that is nothing, and for a question, of
    /// which came its [`WorkflowStep::decision`].
    pub fn result(&self) -> Option<Produced<'a>> {
        let taken = self.taken.filter(|taken| taken.decision.is_none())?;
        if let Some(words) = words(taken) {
            return Some(words.trim())
                .filter(|words| !words.is_empty())
                .map(Produced::Words);
        }
        let text = |value: &Value| match value {
            Value::String(text) => text.clone(),
            value => value.to_string(),
        };
        let data = match taken.result.as_ref()? {
            Value::Null => return None,
            Value::Object(fields) => {
                let lines = fields.iter();
                let lines = lines.map(|(name, value)| format!("{name}: {}", text(value)));
                lines.collect::<Vec<_>>().join("\n")
            }
            value => value.to_string(),
        };
        (!data.is_empty()).then_some(Produced::Data(data))
    }
}

/// What `step` put into words, in Markdown: an agent's, or the text of a value,
/// which is what the server has people read of it.
pub(super) fn words(step: &WorkflowStep) -> Option<&str> {
    let of_result = || {
        let result = step.result.as_ref()?;
        let text = result.as_str();
        text.or_else(|| result.get("text").and_then(Value::as_str))
    };
    step.said.as_deref().or_else(of_result)
}

/// The steps of `detail` in the order of its plan. Those the plan lacks, as
/// all do on a server without it, come after in the order they started.
pub fn steps(detail: &WorkflowRunDetail) -> Vec<Step<'_>> {
    let reached = within_reach(detail);
    let planned = detail.plan.iter().flat_map(|plan| &plan.steps);
    let mut steps: Vec<Step<'_>> = planned
        .map(|planned| {
            let taken = detail.steps.iter().find(|step| step.name == planned.name);
            Step {
                name: &planned.name,
                kind: planned.kind,
                state: state(detail, taken, reached.contains(planned.name.as_str())),
                planned: Some(planned),
                taken,
            }
        })
        .collect();
    let unplanned: Vec<Step<'_>> = detail
        .steps
        .iter()
        .filter(|step| !steps.iter().any(|known| known.name == step.name))
        .map(|step| Step {
            name: &step.name,
            kind: step.kind,
            state: state(detail, Some(step), true),
            planned: None,
            taken: Some(step),
        })
        .collect();
    steps.extend(unplanned);
    steps
}

/// The steps of a run that would follow `plan`, before it starts.
pub fn planned(plan: &WorkflowPlan) -> Vec<Step<'_>> {
    let steps = plan.steps.iter();
    steps
        .map(|planned| Step {
            name: &planned.name,
            kind: planned.kind,
            state: StepState::Pending,
            planned: Some(planned),
            taken: None,
        })
        .collect()
}

/// The step to go to for one named `gone` that worked through a list, once its
/// workers have taken its place: the first that has not started, else the first
/// of them. `None` for any other step.
pub fn in_place_of<'a>(detail: &'a WorkflowRunDetail, gone: &str) -> Option<Step<'a>> {
    let steps = steps(detail);
    if steps.iter().any(|step| step.name == gone) {
        return None;
    }
    let is_worker = |step: &&Step| step.fan_out().is_some_and(|list| list.step == gone);
    let mut workers = steps.iter().filter(is_worker);
    let waits = workers.clone().find(|worker| worker.taken.is_none());
    waits.or_else(|| workers.next()).copied()
}

/// What `step` does in a run of `workflow` that follows `plan`, whichever round
/// it is of: the name of the step that does it first. The workers of one list
/// all do the same.
pub(super) fn role<'s>(workflow: &str, plan: &'s WorkflowPlan, step: &'s str) -> &'s str {
    let mut planned = plan.steps.iter();
    let planned = planned.find(|planned| planned.name == step);
    if let Some(list) = planned.and_then(|planned| planned.fan_out.as_ref()) {
        return &list.step;
    }
    let Some((base, _)) = number(step).filter(|(_, round)| *round > 1) else {
        return step;
    };
    let goes_on = GOES_ON_AS
        .iter()
        .find(|(of, name, _)| *of == workflow && *name == base);
    match goes_on {
        Some((_, _, first)) => first,
        // Several side by side are numbered from the first: `answer-2` is no
        // later round of `answer-1`.
        None if plan.steps.iter().any(|planned| planned.name == base) => base,
        None => step,
    }
}

/// The steps the run went on to from `step`, by the path it took. Of the paths
/// with a step it came to, that is the one it came to first: the others lead to
/// steps that it reached by way of that one.
pub(super) fn went_on_to<'a>(detail: &'a WorkflowRunDetail, step: &Step<'a>) -> &'a [String] {
    let came = |path: &WorkflowPath| {
        let steps = detail.steps.iter();
        let steps = steps.filter(|step| path.steps.contains(&step.name));
        steps
            .filter_map(|step| step.started_at.parse::<Timestamp>().ok())
            .min()
    };
    let planned = step.planned.filter(|_| step.taken.is_some());
    planned
        .into_iter()
        .flat_map(|planned| &planned.next)
        .filter_map(|path| Some((came(path)?, path)))
        .min_by_key(|(at, _)| *at)
        .map_or(&[], |(_, path)| &path.steps)
}

/// The steps the run has come to and those it still may, by its plan.
///
/// From a step that has completed, the run went on by a path that has a step
/// it came to. Until there is one it can be any of them, so what a snapshot
/// misses still counts.
fn within_reach(detail: &WorkflowRunDetail) -> HashSet<&str> {
    let status = |name: &str| {
        let step = detail.steps.iter().find(|step| step.name == name);
        step.map(|step| step.status)
    };
    let came = |path: &WorkflowPath| path.steps.iter().any(|step| status(step).is_some());

    let mut reached = HashSet::new();
    let mut open: Vec<&str> = detail.steps.iter().map(|step| step.name.as_str()).collect();
    let planned = detail.plan.iter().flat_map(|plan| &plan.start);
    open.extend(planned.map(String::as_str));
    while let Some(name) = open.pop() {
        if !reached.insert(name) {
            continue;
        }
        let mut planned = detail.plan.iter().flat_map(|plan| &plan.steps);
        let Some(step) = planned.find(|step| step.name == name) else {
            continue;
        };
        let completed = status(name) == Some(WorkflowStepStatus::Completed);
        let went_on = completed && step.next.iter().any(came);
        for path in step.next.iter().filter(|path| !went_on || came(path)) {
            open.extend(path.steps.iter().map(String::as_str));
        }
    }
    reached
}

/// How far a step is. `reached` says whether the run may come to it when it
/// has not.
fn state(detail: &WorkflowRunDetail, step: Option<&WorkflowStep>, reached: bool) -> StepState {
    let ended = has_ended(&detail.run);
    let Some(step) = step else {
        return if ended || !reached {
            StepState::NeverRan
        } else {
            StepState::Pending
        };
    };
    match step.status {
        WorkflowStepStatus::Completed => StepState::Completed,
        WorkflowStepStatus::Failed if ended && ended_with_run(detail.run.status, step) => {
            StepState::Ended
        }
        WorkflowStepStatus::Failed => StepState::Failed,
        WorkflowStepStatus::Interrupted => StepState::Interrupted,
        WorkflowStepStatus::Queued if detail.run.status == WorkflowRunStatus::Paused => {
            StepState::Paused
        }
        WorkflowStepStatus::Queued => StepState::Queued,
        WorkflowStepStatus::Running => match step.kind {
            WorkflowStepKind::Ask => StepState::NeedsYou,
            WorkflowStepKind::Wait | WorkflowStepKind::Sleep | WorkflowStepKind::Queue => {
                StepState::Waiting
            }
            WorkflowStepKind::Step | WorkflowStepKind::Agent | WorkflowStepKind::Unknown => {
                StepState::Working
            }
        },
        WorkflowStepStatus::Unknown => StepState::Unknown,
    }
}

/// Whether the run's end is what stopped `step`. The server then writes how
/// the run ended in place of why the step failed.
fn ended_with_run(run: WorkflowRunStatus, step: &WorkflowStep) -> bool {
    let word = match run {
        WorkflowRunStatus::Completed => "completed",
        WorkflowRunStatus::Stopped => "stopped",
        WorkflowRunStatus::Skipped => "skipped",
        WorkflowRunStatus::Cancelled => "cancelled",
        _ => return false,
    };
    step.detail.as_deref() == Some(word)
}

#[cfg(test)]
mod tests;
