//! What has happened in a run, the latest first.
//!
//! The server keeps the latest attempt of each step and how many there were,
//! not how the earlier ones ended. So each step has one line for where it got
//! to, and one more for being started again.

use std::cmp::Reverse;

use jiff::Timestamp;
use tern_protocol::workflow::{WorkflowDecision, WorkflowRunDetail};

use super::steps::{Step, StepState, steps};
use super::{Listed, State, has_ended};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Event<'a> {
    /// When it was, as the server wrote it.
    pub at: &'a str,
    /// The step it happened to. `None` for the run itself.
    pub step: Option<&'a str>,
    pub what: What<'a>,
    /// Why, in the server's words.
    pub why: Option<&'a str>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum What<'a> {
    RunStarted,
    RunEnded(State),
    /// The step got in line for a place, behind `ahead` others.
    Queued {
        ahead: u32,
    },
    /// The step started, for the `attempt`th time.
    Started {
        attempt: u32,
    },
    /// The step asked a person.
    Asked,
    Decided(&'a WorkflowDecision),
    Completed,
    Failed,
    Interrupted,
}

/// What has happened in the run of `detail`, the latest first. Of what
/// happened at once, the step that comes later in the plan is first.
pub fn events(detail: &WorkflowRunDetail) -> Vec<Event<'_>> {
    let run = &detail.run;
    let of_run = |at, what, why| Event {
        at,
        step: None,
        what,
        why,
    };
    let mut events = vec![of_run(run.started_at.as_str(), What::RunStarted, None)];
    for step in steps(detail) {
        events.extend(of_step(&step));
    }
    if has_ended(run) {
        let at = run.ended_at.as_deref().unwrap_or(&run.updated_at);
        let listed = Listed {
            run,
            questions: Vec::new(),
        };
        let what = What::RunEnded(listed.state());
        events.push(of_run(at, what, run.detail.as_deref()));
    }
    let mut events: Vec<(Timestamp, Event)> = events
        .into_iter()
        .filter_map(|event| Some((event.at.parse().ok()?, event)))
        .collect();
    events.reverse();
    events.sort_by_key(|(at, _)| Reverse(*at));
    events.into_iter().map(|(_, event)| event).collect()
}

/// What has happened to `step`, the first first.
fn of_step<'a>(step: &Step<'a>) -> Vec<Event<'a>> {
    let Some(taken) = step.taken else {
        return Vec::new();
    };
    let attempt = taken.attempts;
    let started = match step.state {
        StepState::Queued | StepState::Paused => Some(What::Queued {
            ahead: taken.ahead.unwrap_or(0),
        }),
        StepState::NeedsYou => Some(What::Asked),
        StepState::Unknown => Some(What::Started { attempt }),
        _ if attempt > 1 || step.is_under_way() => Some(What::Started { attempt }),
        _ => None,
    };
    let ended = taken.ended_at.as_ref().unwrap_or(&taken.started_at);
    let came_of_it = match (&taken.decision, step.state) {
        (Some(decision), _) => Some((&decision.at, What::Decided(decision))),
        (None, StepState::Completed) => Some((ended, What::Completed)),
        (None, StepState::Failed) => Some((ended, What::Failed)),
        (None, StepState::Interrupted) => Some((ended, What::Interrupted)),
        // The run's own end says what became of one that ended with it.
        _ => None,
    };
    let why = taken
        .detail
        .as_deref()
        .filter(|_| step.state != StepState::Ended);
    let event = |at: &'a String, what, why| Event {
        at,
        step: Some(step.name),
        what,
        why,
    };
    let started = started.map(|what| event(&taken.started_at, what, None));
    let came_of_it = came_of_it.map(|(at, what)| event(at, what, why));
    started.into_iter().chain(came_of_it).collect()
}

#[cfg(test)]
mod tests;
