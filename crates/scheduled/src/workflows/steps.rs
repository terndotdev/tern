//! The steps of a run in the order of its plan, and how far each is.

use std::collections::HashSet;

use tern_protocol::workflow::{
    WorkflowPath, WorkflowPlanStep, WorkflowRunDetail, WorkflowRunStatus, WorkflowStep,
    WorkflowStepKind, WorkflowStepStatus,
};

use super::has_ended;

/// How far a step is, as one word says it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StepState {
    /// The run has not come to it yet.
    Pending,
    Queued,
    Working,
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
        WorkflowStepStatus::Queued => StepState::Queued,
        WorkflowStepStatus::Running if step.kind == WorkflowStepKind::Ask => StepState::NeedsYou,
        WorkflowStepStatus::Running => StepState::Working,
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
